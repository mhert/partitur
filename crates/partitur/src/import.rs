//! `partitur import --claude`: brings the sessions of the Claude Code accounts the configuration
//! names into Partitur's data folder.
//!
//! Every backend whose command is `claude-agent-acp` (with any extension, such as `.cmd` or
//! `.exe`) is an account ([`claude_accounts`]); its
//! folder is its `CLAUDE_CONFIG_DIR`, else this process's, else `~/.claude`. Backends sharing a
//! folder make one account, owned by the default backend when it is among them and else by the
//! first by name. Each account's session files, `projects/*/*.jsonl` (so a session's
//! `subagents` folder is never read), are parsed; a file that cannot be read, or holds no JSON,
//! is skipped as unreadable and one without a conversation as empty. Every session folder that
//! exists is resolved to its canonical path and asked about with git ([`git::folder_facts`]).
//!
//! [`run`] then loads the data folder's projects and sessions with the app's own store, scans
//! the folders of the projects the sessions to import would create, plans the import with
//! [`partitur_core::import::build_plan`] and reports it. A dry run stops there and writes
//! nothing. A real run first takes the data folder's lock, which a running Partitur holds, then
//! saves the projects with the new ones and writes each session: its images into its
//! attachment folder, its transcript, and only then the session itself, so an interrupted run
//! leaves no session without its transcript. A session that fails to be written is removed
//! again, reported with its file and counted, and the run goes on with the next. The Claude
//! folders are only ever read.
//!
//! [`Ending::of`] turns a run's result into what the command prints and its exit status, and
//! [`lock_for_start`] is the lock a normal start of the app holds on the data folder.

pub mod git;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use base64::Engine;
use partitur_backend_acp::ADAPTER_COMMAND;
use partitur_core::import::{
    Account, Candidate, ImportPlan, ParseError, Planned, SkipReason, Skipped, build_plan,
    new_project_roots, parse_session, render, skip_reason,
};
use partitur_core::{
    BackendId, BackendSessionId, Project, ProjectId, Session, Store, discover_project,
};
use partitur_store::files::scan_folder;
use partitur_store::{DataLock, FileStore, LockError, StatePaths};

use partitur_config::{Config, expand_home};

/// What a refused lock reports: the data folder is in use.
const RUNNING: &str = "Partitur is running; close it and run the import again";

/// The Claude Code accounts `config` names: one per configuration folder, each owned by one of
/// the backends that run the Claude Code adapter in it (a command named `claude-agent-acp`,
/// with or without an extension), sorted by that backend's name.
///
/// A backend's folder is its `CLAUDE_CONFIG_DIR` with a leading `~` expanded against `home`,
/// else `inherited` (this process's `CLAUDE_CONFIG_DIR`), else `home/.claude`. Of the backends
/// sharing a folder the default one owns it, else the first by name.
#[must_use]
pub fn claude_accounts(config: &Config, inherited: Option<&Path>, home: &Path) -> Vec<Account> {
    let mut owners: BTreeMap<PathBuf, BackendId> = BTreeMap::new();
    for (backend, entry) in &config.backends {
        if entry.command.file_stem().and_then(|name| name.to_str()) != Some(ADAPTER_COMMAND) {
            continue;
        }
        let folder = entry.env.get("CLAUDE_CONFIG_DIR").map_or_else(
            || inherited.map_or_else(|| home.join(".claude"), Path::to_path_buf),
            |value| PathBuf::from(expand_home(value, home)),
        );
        let is_default = config.default.as_ref() == Some(backend);
        owners
            .entry(folder)
            .and_modify(|owner| {
                if is_default {
                    *owner = backend.clone();
                }
            })
            .or_insert_with(|| backend.clone());
    }
    let mut accounts: Vec<Account> = owners
        .into_iter()
        .map(|(folder, backend)| Account { backend, folder })
        .collect();
    accounts.sort_by(|a, b| a.backend.cmp(&b.backend));
    accounts
}

/// What a run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The report to print: the sessions that failed, then the plan, ending in the totals.
    pub report: String,
    /// How many sessions failed to be written.
    pub failed: usize,
}

/// Imports the sessions of the Claude Code accounts `config` names into the data folder
/// `data_dir`, or with `dry_run` only plans it; `home` and `inherited` locate the accounts as
/// [`claude_accounts`] does.
///
/// # Errors
///
/// Fails when the data folder's lock is held (Partitur is running) or cannot be taken, when the
/// stored projects or sessions cannot be read, among them a data folder of a newer format or a
/// file where the data folder belongs, and when the projects cannot be saved. A session that fails to be written is no error: it is
/// counted in the outcome.
pub fn run(
    data_dir: &Path,
    config: &Config,
    home: &Path,
    inherited: Option<&Path>,
    dry_run: bool,
) -> anyhow::Result<Outcome> {
    let temp_dir = std::env::temp_dir();
    let temp_dir = partitur_process::canonical(&temp_dir).unwrap_or(temp_dir);
    import_into(data_dir, config, home, inherited, dry_run, &temp_dir)
}

/// [`run`] with `temp_dir` as the temporary folder, whose sessions are skipped as scratch.
fn import_into(
    data_dir: &Path,
    config: &Config,
    home: &Path,
    inherited: Option<&Path>,
    dry_run: bool,
    temp_dir: &Path,
) -> anyhow::Result<Outcome> {
    let paths = StatePaths::under(data_dir);
    let _lock = if dry_run { None } else { Some(lock(&paths)?) };
    // The store reads a missing data folder as an empty one. A file in its place reads the same
    // on Windows, where opening a path below a file reports it missing, so it is refused here.
    if data_dir.exists() && !data_dir.is_dir() {
        return Err(anyhow::anyhow!("{} is not a folder", data_dir.display()))
            .context("failed to read the projects");
    }
    let store = FileStore::new(paths);
    let projects = store
        .load_projects()
        .context("failed to read the projects")?;
    let mut sessions = HashMap::new();
    for project in &projects {
        let list = store
            .load_sessions(project.id.clone())
            .with_context(|| format!("failed to read the sessions of {}", project.name))?;
        sessions.insert(project.id.clone(), list);
    }
    let existing: Vec<Session> = sessions.values().flatten().cloned().collect();

    let (cands, unreadable) = read_accounts(&claude_accounts(config, inherited, home));
    let facts: BTreeMap<_, _> = cands
        .iter()
        .map(|c| (c.session.cwd.clone(), git::folder_facts(&c.session.cwd)))
        .collect();
    // Only the sessions that are imported may need a new project.
    let refs: Vec<&Candidate> = cands
        .iter()
        .filter(|c| skip_reason(c, &cands, &existing, temp_dir).is_none())
        .collect();
    let new_projects: Vec<Project> = new_project_roots(&refs, &projects, &facts)
        .iter()
        .filter_map(|root| scan_folder(root).ok())
        .map(|listing| discover_project(&listing))
        .collect();
    let files: HashMap<_, _> = cands
        .iter()
        .map(|c| ((c.backend.clone(), c.session.id.clone()), c.file.clone()))
        .collect();
    let mut plan = build_plan(
        cands,
        unreadable,
        &projects,
        new_projects,
        &existing,
        &facts,
        temp_dir,
    );
    if dry_run {
        return Ok(Outcome {
            report: render(&plan, &projects, true),
            failed: 0,
        });
    }

    let everywhere: Vec<Project> = projects.iter().chain(&plan.new_projects).cloned().collect();
    store
        .save_projects(&everywhere)
        .context("failed to save the projects")?;
    let (report, failed) = write_sessions(&store, &mut plan, &mut sessions, &files);
    Ok(Outcome {
        report: report + &render(&plan, &projects, false),
        failed,
    })
}

/// How a run of the command ends: what it prints and its exit status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ending {
    /// The run went through: the report for stdout, and whether a session failed.
    Printed {
        /// The report, ending in the totals and, when sessions failed, their number.
        report: String,
        /// Whether a session failed to be written.
        failed: bool,
    },
    /// The run could not start or stopped: the error for stderr.
    Stopped(String),
}

impl Ending {
    /// The ending of a run that produced `result`.
    #[must_use]
    pub fn of(result: anyhow::Result<Outcome>) -> Self {
        match result {
            Ok(outcome) if outcome.failed > 0 => Self::Printed {
                report: format!("{} Failed {}.", outcome.report, outcome.failed),
                failed: true,
            },
            Ok(outcome) => Self::Printed {
                report: outcome.report,
                failed: false,
            },
            Err(error) => Self::Stopped(format!("{error:#}")),
        }
    }

    /// The exit status: 0 when every session was written, else 1.
    #[must_use]
    pub fn code(&self) -> u8 {
        match self {
            Self::Printed { failed: false, .. } => 0,
            Self::Printed { failed: true, .. } | Self::Stopped(_) => 1,
        }
    }
}

/// The lock a normal start of the app holds on the data folder `data_dir`; none for a
/// `throwaway` folder (the smoke check's, fresh and nobody else's). A lock that cannot be taken
/// for another reason than that it is held is logged, and the start goes on without it.
///
/// # Errors
///
/// [`LockError::Held`] when another Partitur or an import holds the folder.
pub fn lock_for_start(throwaway: bool, data_dir: &Path) -> Result<Option<DataLock>, LockError> {
    if throwaway {
        return Ok(None);
    }
    match DataLock::acquire(&StatePaths::under(data_dir)) {
        Ok(lock) => Ok(Some(lock)),
        Err(LockError::Held) => Err(LockError::Held),
        Err(error) => {
            tracing::warn!(%error, "the data folder is not locked");
            Ok(None)
        }
    }
}

/// The data folder's lock, or the error that it is in use.
fn lock(paths: &StatePaths) -> anyhow::Result<DataLock> {
    match DataLock::acquire(paths) {
        Ok(lock) => Ok(lock),
        Err(LockError::Held) => bail!(RUNNING),
        Err(error) => Err(error.into()),
    }
}

/// The sessions of every account's files, and the files that could not be read as one.
fn read_accounts(accounts: &[Account]) -> (Vec<Candidate>, Vec<Skipped>) {
    let mut cands = Vec::new();
    let mut unreadable = Vec::new();
    for account in accounts {
        for file in session_files(&account.folder) {
            let id = file
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            let parsed = fs::read_to_string(&file)
                .map_err(|_| ParseError::NotJsonLines)
                .and_then(|text| parse_session(&id, &text));
            match parsed {
                Ok(mut session) => {
                    if let Ok(canonical) = partitur_process::canonical(&session.cwd) {
                        session.cwd = canonical;
                    }
                    cands.push(Candidate {
                        backend: account.backend.clone(),
                        account: account.folder.clone(),
                        file,
                        session,
                    });
                }
                Err(error) => unreadable.push(Skipped {
                    file,
                    folder: None,
                    reason: match error {
                        ParseError::NotJsonLines => SkipReason::Unreadable,
                        ParseError::NoConversation => SkipReason::Empty,
                    },
                }),
            }
        }
    }
    (cands, unreadable)
}

/// The session files of the account folder `folder`: `projects/*/*.jsonl`, sorted. Folders
/// that cannot be listed hold none.
fn session_files(folder: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = entries(&folder.join("projects"))
        .into_iter()
        .filter(|dir| dir.is_dir())
        .flat_map(|dir| entries(&dir))
        .filter(|file| file.is_file() && file.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    files
}

/// The paths of the entries of `dir`, none when it cannot be listed.
fn entries(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

/// Writes every planned session of `plan` and adds it to its project's list in `sessions`.
/// Returns a line for each session that failed, each naming its file from `files`, and how
/// many failed; the failed ones are dropped from `plan`.
fn write_sessions(
    store: &FileStore,
    plan: &mut ImportPlan,
    sessions: &mut HashMap<ProjectId, Vec<Session>>,
    files: &HashMap<(BackendId, BackendSessionId), PathBuf>,
) -> (String, usize) {
    let mut report = String::new();
    let mut failed = 0;
    plan.imports.retain(|planned| {
        let list = sessions.entry(planned.project.clone()).or_default();
        match write_session(store, planned, list) {
            Ok(()) => true,
            Err(error) => {
                let file = planned
                    .session
                    .backend_session
                    .clone()
                    .and_then(|id| files.get(&(planned.session.backend.clone(), id)))
                    .map_or_else(String::new, |file| file.display().to_string());
                let _ = writeln!(report, "Failed to import {file}: {error:#}");
                failed += 1;
                false
            }
        }
    });
    (report, failed)
}

/// Writes `planned`'s images and transcript, then adds its session to `list`, the sessions of
/// its project, and saves that list. When a step fails, what was written of the session is
/// removed again and it is left out of `list`.
fn write_session(
    store: &FileStore,
    planned: &Planned,
    list: &mut Vec<Session>,
) -> anyhow::Result<()> {
    let (project, session) = (&planned.project, &planned.session);
    let written = write_history(store, planned).and_then(|()| {
        list.push(session.clone());
        store.save_sessions(project.clone(), list).map_err(|error| {
            list.pop();
            error.into()
        })
    });
    if written.is_err() {
        // Best effort: the error that matters is the one that stopped the write.
        let _ = store.delete_records(project.clone(), session.id.clone());
    }
    written
}

/// Writes `planned`'s images into its attachment folder and its transcript.
fn write_history(store: &FileStore, planned: &Planned) -> anyhow::Result<()> {
    let (project, session) = (&planned.project, &planned.session);
    let images = planned
        .images
        .iter()
        .map(|image| {
            base64::engine::general_purpose::STANDARD
                .decode(&image.base64)
                .map(|bytes| (&image.name, bytes))
                .with_context(|| format!("the image {} is not base64", image.name))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if !images.is_empty() {
        let dir = store.attachment_dir(project.clone(), session.id.clone())?;
        fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
        for (name, bytes) in images {
            let path = dir.join(name);
            fs::write(&path, bytes).with_context(|| format!("cannot write {}", path.display()))?;
        }
    }
    for record in &planned.records {
        store.append_record(project.clone(), session.id.clone(), record)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::at;
    use partitur_core::{Machine, MachinePath, RepositoryId, Scope};

    use super::git::tests::init_repo;
    use super::*;
    use crate::test_support::processes;

    fn config(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    fn id(name: &str) -> BackendId {
        BackendId::try_from(name).unwrap()
    }

    #[test]
    fn accounts_from_backends() {
        let home = Path::new("/home/u");
        let config = config(
            r#"
            default = "claude-main"
            [backends.claude-main]
            command = "claude-agent-acp"
            env = { CLAUDE_CONFIG_DIR = "~/.claude-main" }
            [backends.copilot]
            command = "copilot"
            args = ["--acp"]
            [backends.plain]
            command = "/opt/bin/claude-agent-acp"
            "#,
        );
        assert_eq!(
            claude_accounts(&config, None, home),
            vec![
                Account {
                    backend: id("claude-main"),
                    folder: home.join(".claude-main"),
                },
                Account {
                    backend: id("plain"),
                    folder: home.join(".claude"),
                },
            ]
        );
        assert_eq!(
            claude_accounts(&config, Some(Path::new("/elsewhere")), home)[1],
            Account {
                backend: id("plain"),
                folder: PathBuf::from("/elsewhere"),
            }
        );
    }

    #[test]
    fn shared_folder_goes_to_the_default() {
        let home = Path::new("/home/u");
        let shared = |default: &str| {
            config(&format!(
                r#"
                default = "{default}"
                [backends.a]
                command = "claude-agent-acp"
                [backends.b]
                command = "claude-agent-acp"
                [backends.c]
                command = "claude-agent-acp"
                [backends.d]
                command = "copilot"
                "#
            ))
        };
        let only = |backend: &str| {
            vec![Account {
                backend: id(backend),
                folder: home.join(".claude"),
            }]
        };
        assert_eq!(claude_accounts(&shared("b"), None, home), only("b"));
        assert_eq!(claude_accounts(&shared("c"), None, home), only("c"));
        assert_eq!(claude_accounts(&shared("d"), None, home), only("a"));
    }

    #[test]
    fn an_adapter_with_an_extension_counts() {
        let home = Path::new("/home/u");
        let config = config(
            r#"
            [backends.cmd]
            command = "C:/npm/claude-agent-acp.cmd"
            env = { CLAUDE_CONFIG_DIR = "/one" }
            [backends.exe]
            command = "claude-agent-acp.exe"
            env = { CLAUDE_CONFIG_DIR = "/two" }
            [backends.other]
            command = "claude-agent-acp-old"
            "#,
        );
        let backends: Vec<BackendId> = claude_accounts(&config, None, home)
            .into_iter()
            .map(|account| account.backend)
            .collect();
        assert_eq!(backends, vec![id("cmd"), id("exe")]);
    }

    /// The temporary folder the tests' imports skip as scratch: none of their folders. The
    /// system's own would hold them all.
    const SCRATCH: &str = "/scratch-of-the-tests";

    /// A folder for a test's repositories.
    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = partitur_process::canonical(dir.path()).unwrap();
        (dir, root)
    }

    /// One user line and one agent reply in `cwd`, the user's carrying `content`.
    fn session_text(cwd: &Path, content: &serde_json::Value) -> String {
        let user = serde_json::json!({
            "type": "user", "uuid": "u1", "parentUuid": null, "cwd": cwd,
            "timestamp": "2026-05-01T10:00:00Z",
            "message": {"role": "user", "content": content},
        });
        let agent = serde_json::json!({
            "type": "assistant", "uuid": "u2", "parentUuid": "u1",
            "timestamp": "2026-05-01T10:05:00Z",
            "message": {"role": "assistant", "content": [{"type": "text", "text": "Done"}]},
        });
        let mut text = String::new();
        writeln!(text, "{user}").unwrap();
        writeln!(text, "{agent}").unwrap();
        text
    }

    /// A home with the account `.claude-main`, a data folder and the configuration naming it.
    struct Setup {
        _dir: tempfile::TempDir,
        home: PathBuf,
        data: PathBuf,
        config: Config,
    }

    impl Setup {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let data = dir.path().join("data");
            let config = config(
                r#"
                [backends.claude-main]
                command = "claude-agent-acp"
                env = { CLAUDE_CONFIG_DIR = "~/.claude-main" }
                "#,
            );
            Self {
                _dir: dir,
                home,
                data,
                config,
            }
        }

        /// Writes the session file `id` of the account with `text`.
        fn session(&self, id: &str, text: &str) -> PathBuf {
            // Joined part by part, so the path reads as the import's folder scan prints it.
            let dir = self.home.join(".claude-main").join("projects").join("-w-p");
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join(format!("{id}.jsonl"));
            fs::write(&file, text).unwrap();
            file
        }

        fn run(&self, dry_run: bool) -> anyhow::Result<Outcome> {
            import_into(
                &self.data,
                &self.config,
                &self.home,
                None,
                dry_run,
                Path::new(SCRATCH),
            )
        }

        fn store(&self) -> FileStore {
            FileStore::new(StatePaths::under(&self.data))
        }
    }

    #[test]
    fn dry_run_writes_nothing() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        setup.session("s-1", &session_text(&repo, &"Fix it".into()));

        let outcome = setup.run(true).unwrap();
        assert!(
            outcome.report.ends_with("Would import 1, skip 0."),
            "{}",
            outcome.report
        );
        assert!(outcome.report.contains("p (new, "), "{}", outcome.report);
        assert_eq!(outcome.failed, 0);
        assert!(!setup.data.join("projects.json").exists());
        assert!(!setup.data.exists());
    }

    #[test]
    fn import_creates_project_and_session() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        let text = session_text(&repo, &"Fix it".into());
        setup.session("s-1", &text);

        let outcome = setup.run(false).unwrap();
        assert!(
            outcome.report.ends_with("Imported 1, skipped 0."),
            "{}",
            outcome.report
        );
        assert_eq!(outcome.failed, 0);
        let store = setup.store();
        let projects = store.load_projects().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].root, at(repo));
        let sessions = store.load_sessions(projects[0].id.clone()).unwrap();
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(
            session
                .backend_session
                .as_ref()
                .map(BackendSessionId::as_str),
            Some("s-1")
        );
        assert_eq!(session.backend, id("claude-main"));
        assert_eq!(session.scope, Scope::Project);
        assert_eq!(
            store
                .load_records(projects[0].id.clone(), session.id.clone())
                .unwrap(),
            parse_session("s-1", &text).unwrap().records
        );
        // The stored meta carries the history's marks, so loading never rewrites it.
        let meta = StatePaths::under(&setup.data).meta_file(&projects[0].id, &session.id);
        let stored: serde_json::Value = serde_json::from_slice(&fs::read(meta).unwrap()).unwrap();
        assert_eq!(stored["history"]["has_history"], serde_json::json!(true));
    }

    #[test]
    fn no_project_is_made_for_a_skipped_session() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        setup.session("s-1", &session_text(&repo, &"Fix it".into()));

        // The workspace is the temporary folder here, so the session is scratch.
        let outcome =
            import_into(&setup.data, &setup.config, &setup.home, None, false, &root).unwrap();
        assert!(
            outcome.report.ends_with("Imported 0, skipped 1."),
            "{}",
            outcome.report
        );
        assert!(setup.store().load_projects().unwrap().is_empty());
    }

    /// A session planned into a fresh project of `setup`'s data folder, not yet written.
    fn planned(setup: &Setup) -> Planned {
        let text = session_text(Path::new("/w/p"), &"Fix it".into());
        let candidate = Candidate {
            backend: id("claude-main"),
            account: setup.home.join(".claude-main"),
            file: PathBuf::from("/s-1.jsonl"),
            session: parse_session("s-1", &text).unwrap(),
        };
        let placement = partitur_core::import::Placement {
            project: ProjectId::new(),
            scope: Scope::Project,
            workspace: partitur_core::Workspace::CheckedOut,
        };
        Planned {
            project: placement.project.clone(),
            session: partitur_core::import::imported_session(&candidate, &placement),
            records: candidate.session.records.clone(),
            images: vec![],
        }
    }

    #[test]
    fn a_transcript_that_fails_leaves_nothing_behind() {
        let setup = Setup::new();
        let planned = planned(&setup);
        let paths = StatePaths::under(&setup.data);
        // A folder where the transcript belongs: the session's folder exists, its file cannot.
        fs::create_dir_all(paths.history_file(&planned.project, &planned.session.id)).unwrap();
        let mut list = vec![];

        assert!(write_session(&setup.store(), &planned, &mut list).is_err());
        assert!(list.is_empty());
        assert!(
            !paths
                .session_dir(&planned.project, &planned.session.id)
                .exists()
        );
    }

    #[test]
    fn a_list_that_cannot_be_saved_drops_the_session() {
        let setup = Setup::new();
        let planned = planned(&setup);
        let paths = StatePaths::under(&setup.data);
        // A folder where the session's meta belongs.
        fs::create_dir_all(paths.meta_file(&planned.project, &planned.session.id)).unwrap();
        let mut list = vec![];

        assert!(write_session(&setup.store(), &planned, &mut list).is_err());
        assert!(list.is_empty());
    }

    #[test]
    fn a_session_written_whole_joins_the_list() {
        let setup = Setup::new();
        let planned = planned(&setup);
        let mut list = vec![];

        write_session(&setup.store(), &planned, &mut list).unwrap();
        assert_eq!(list, vec![planned.session.clone()]);
        assert_eq!(
            setup
                .store()
                .load_records(planned.project, planned.session.id)
                .unwrap(),
            planned.records
        );
    }

    #[test]
    fn the_ending_prints_the_report_or_the_error() {
        let outcome = |failed| Outcome {
            report: "Imported 1, skipped 0.".into(),
            failed,
        };
        let done = Ending::of(Ok(outcome(0)));
        assert_eq!(
            done,
            Ending::Printed {
                report: "Imported 1, skipped 0.".into(),
                failed: false
            }
        );
        assert_eq!(done.code(), 0);
        let failed = Ending::of(Ok(outcome(2)));
        assert_eq!(
            failed,
            Ending::Printed {
                report: "Imported 1, skipped 0. Failed 2.".into(),
                failed: true
            }
        );
        assert_eq!(failed.code(), 1);
        let stopped = Ending::of(Err(anyhow::anyhow!("inner").context("outer")));
        assert_eq!(stopped, Ending::Stopped("outer: inner".into()));
        assert_eq!(stopped.code(), 1);
    }

    #[test]
    fn a_start_locks_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");

        assert!(lock_for_start(true, &data).unwrap().is_none());
        assert!(!data.exists());
        let lock = lock_for_start(false, &data).unwrap();
        assert!(lock.is_some());
        assert!(matches!(lock_for_start(false, &data), Err(LockError::Held)));
        drop(lock);
        // A file where the data folder belongs cannot be locked: the start goes on without.
        let blocked = dir.path().join("file");
        fs::write(&blocked, "").unwrap();
        assert!(lock_for_start(false, &blocked).unwrap().is_none());
    }

    #[test]
    fn rerun_skips_imported() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        setup.session("s-1", &session_text(&repo, &"Fix it".into()));

        setup.run(false).unwrap();
        let outcome = setup.run(false).unwrap();
        assert!(
            outcome.report.ends_with("Imported 0, skipped 1."),
            "{}",
            outcome.report
        );
        assert_eq!(setup.store().load_projects().unwrap().len(), 1);
    }

    #[test]
    fn run_skips_sessions_in_the_temporary_folder_as_scratch() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        setup.session("s-1", &session_text(&repo, &"Fix it".into()));

        let outcome = run(&setup.data, &setup.config, &setup.home, None, true).unwrap();
        assert!(
            outcome.report.starts_with("Skipped, scratch  1\n"),
            "{}",
            outcome.report
        );
    }

    #[test]
    fn refuses_while_locked() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        setup.session("s-1", &session_text(&repo, &"Fix it".into()));
        let _lock = DataLock::acquire(&StatePaths::under(&setup.data)).unwrap();

        let error = setup.run(false).unwrap_err();
        assert_eq!(error.to_string(), RUNNING);
        assert_eq!(
            RUNNING,
            "Partitur is running; close it and run the import again"
        );
        assert!(setup.run(true).is_ok());
        assert!(!setup.data.join("projects.json").exists());
    }

    #[test]
    fn an_unusable_data_folder_stops_the_run() {
        let setup = Setup::new();
        // A file where the data folder belongs can be neither locked nor read.
        fs::write(&setup.data, "").unwrap();
        let error = setup.run(false).unwrap_err();
        assert!(error.to_string().starts_with("cannot lock"), "{error}");
        let error = setup.run(true).unwrap_err();
        assert!(
            format!("{error:#}").starts_with("failed to read the projects"),
            "{error:#}"
        );
    }

    #[test]
    fn writes_images_into_the_attachment_folder() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        let content = serde_json::json!([
            {"type": "text", "text": "look"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "aGVsbG8="}},
        ]);
        setup.session("s-1", &session_text(&repo, &content));

        setup.run(false).unwrap();
        let store = setup.store();
        let project = store.load_projects().unwrap().remove(0);
        let session = store.load_sessions(project.id.clone()).unwrap().remove(0);
        let dir = store.attachment_dir(project.id, session.id).unwrap();
        assert_eq!(fs::read(dir.join("image-1.png")).unwrap(), b"hello");
    }

    #[test]
    fn a_session_that_cannot_be_written_fails_alone() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        let content = serde_json::json!([
            {"type": "text", "text": "look"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "not base64!"}},
        ]);
        let bad = setup.session("s-1", &session_text(&repo, &content));
        // Other message ids, so neither session is a copy of the other.
        let other = session_text(&repo, &"Fix it".into())
            .replace("\"u1\"", "\"v1\"")
            .replace("\"u2\"", "\"v2\"");
        setup.session("s-2", &other);

        let outcome = setup.run(false).unwrap();
        assert_eq!(outcome.failed, 1);
        assert!(
            outcome.report.starts_with(&format!(
                "Failed to import {}: the image image-1.png is not base64",
                bad.display()
            )),
            "{}",
            outcome.report
        );
        assert!(
            outcome.report.ends_with("Imported 1, skipped 0."),
            "{}",
            outcome.report
        );
        let store = setup.store();
        let project = store.load_projects().unwrap().remove(0);
        let sessions = store.load_sessions(project.id).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0]
                .backend_session
                .as_ref()
                .map(BackendSessionId::as_str),
            Some("s-2")
        );
    }

    #[test]
    fn unreadable_and_empty_files_are_skipped() {
        let setup = Setup::new();
        setup.session("junk", "not json\n");
        setup.session("quiet", "{\"type\":\"ai-title\",\"aiTitle\":\"x\"}\n");
        fs::create_dir_all(setup.home.join(".claude-main/projects/-w-p/s-1/subagents")).unwrap();
        fs::write(
            setup
                .home
                .join(".claude-main/projects/-w-p/s-1/subagents/a.jsonl"),
            "not json\n",
        )
        .unwrap();
        fs::write(setup.home.join(".claude-main/projects/-w-p/notes.txt"), "x").unwrap();
        fs::write(setup.home.join(".claude-main/projects/stray.jsonl"), "x").unwrap();

        let outcome = setup.run(true).unwrap();
        assert!(
            outcome.report.contains("Skipped, empty  1"),
            "{}",
            outcome.report
        );
        assert!(
            outcome.report.contains("Skipped, unreadable  1"),
            "{}",
            outcome.report
        );
        assert!(
            outcome.report.ends_with("Would import 0, skip 2."),
            "{}",
            outcome.report
        );
    }

    #[test]
    fn existing_project_gets_repo_scoped_session() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let work = root.join("work");
        init_repo(&work.join("a"));
        init_repo(&work.join("b"));
        let setup = Setup::new();
        let project = discover_project(&scan_folder(&work).unwrap());
        setup
            .store()
            .save_projects(std::slice::from_ref(&project))
            .unwrap();
        setup.session("s-1", &session_text(&work.join("b"), &"Fix it".into()));

        let outcome = setup.run(false).unwrap();
        assert!(
            outcome.report.starts_with("work (existing)\n  b  1\n"),
            "{}",
            outcome.report
        );
        let store = setup.store();
        assert_eq!(store.load_projects().unwrap(), vec![project.clone()]);
        let sessions = store.load_sessions(project.id).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].scope,
            Scope::Repository(RepositoryId::try_from("b").unwrap())
        );
    }

    /// Every file below `dir` with its bytes, sorted by path.
    fn files_below(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        for entry in entries(dir) {
            if entry.is_dir() {
                files.extend(files_below(&entry));
            } else {
                files.push((entry.clone(), fs::read(&entry).unwrap()));
            }
        }
        files.sort();
        files
    }

    #[test]
    fn an_import_leaves_a_remote_project_alone() {
        let _processes = processes();
        let (_dir, root) = workspace();
        let repo = root.join("p");
        init_repo(&repo);
        let setup = Setup::new();
        // The same folder as the session's, but on another computer.
        let the_host = Machine::Host(partitur_core::testing::host("host"));
        let mut remote = discover_project(&scan_folder(&repo).unwrap());
        remote.root = MachinePath::new(the_host.clone(), &repo);
        for repository in &mut remote.repositories {
            repository.path = MachinePath::new(the_host.clone(), &repo);
        }
        setup
            .store()
            .save_projects(std::slice::from_ref(&remote))
            .unwrap();
        let session = partitur_core::import::imported_session(
            &Candidate {
                backend: id("claude-main"),
                account: setup.home.join(".claude-main"),
                file: PathBuf::new(),
                session: parse_session("s-0", &session_text(&repo, &"Old".into())).unwrap(),
            },
            &partitur_core::import::Placement {
                project: remote.id.clone(),
                scope: Scope::Project,
                workspace: partitur_core::Workspace::CheckedOut,
            },
        );
        setup
            .store()
            .save_sessions(remote.id.clone(), std::slice::from_ref(&session))
            .unwrap();
        let project_dir = StatePaths::under(&setup.data)
            .session_dir(&remote.id, &session.id)
            .parent()
            .unwrap()
            .to_path_buf();
        let before = files_below(&project_dir);
        setup.session("s-1", &session_text(&repo, &"Fix it".into()));

        let outcome = setup.run(false).unwrap();

        assert!(
            outcome.report.ends_with("Imported 1, skipped 0."),
            "{}",
            outcome.report
        );
        assert_eq!(files_below(&project_dir), before);
        let projects = setup.store().load_projects().unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!(projects[0], remote);
        assert_eq!(projects[1].root, at(&repo));
        let imported = setup.store().load_sessions(projects[1].id.clone()).unwrap();
        assert_eq!(imported.len(), 1);
    }
}
