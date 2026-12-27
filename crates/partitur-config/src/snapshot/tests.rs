#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use partitur_core::testing::host;
use partitur_core::{
    BackendEntry, BackendId, BackendInfo, ConfigFileError, ConfigProblem, Fingerprint, HostEntry,
    ProblemAt, Thinking,
};

use super::{fingerprint, problem, snapshot};
use crate::file::parse;
use crate::{BackendConfig, ConfigError, global_settings};

fn id(name: &str) -> BackendId {
    BackendId::try_from(name).unwrap()
}

fn path() -> PathBuf {
    PathBuf::from("/home/u/.config/partitur/config.toml")
}

/// Every command is found.
fn everywhere(_: &BackendConfig) -> bool {
    true
}

/// The problem of a file that parses as TOML.
fn problem_of(text: &str) -> ConfigProblem {
    snapshot(&path(), Some(text), &everywhere)
        .unwrap()
        .applied
        .unwrap_err()
}

#[test]
fn a_missing_file_is_the_builtin_config() {
    let snap = snapshot(&path(), None, &|_| false).unwrap();

    assert_eq!(snap.path, path());
    assert_eq!(snap.fingerprint, Fingerprint::MISSING);
    assert_eq!(snap.values.backends, Vec::new());
    assert_eq!(snap.values.default, None);
    assert_eq!(snap.values.worktree_path, None);
    assert_eq!(snap.values.link_opener, None);
    assert_eq!(snap.values.file_opener, None);
    assert_eq!(snap.values.command_check_model, None);
    assert_eq!(snap.values.notify, None);
    assert!(snap.values.update_check);
    assert_eq!(snap.values.unresolved, BTreeSet::new());
    let applied = snap.applied.unwrap();
    assert_eq!(applied.default, id("claude"));
    assert_eq!(
        applied.backends,
        vec![BackendInfo {
            id: id("claude"),
            name: "claude".into(),
            command: "claude-agent-acp".into(),
        }]
    );
    assert!(applied.update_check);
    assert_eq!(applied.global.link_opener(), None);
}

#[test]
fn a_valid_file_applies() {
    let text = "link_opener = \"firefox -P work\"\n\
                file_opener = \"code -g {path}:{line}\"\n\
                worktree_path = \"~/wt/{repo}/{branch}\"\n\
                command_check_model = \"claude-main/haiku\"\n\
                notify = [\"gate\"]\n\
                update_check = false\n\
                [backends.main]\n\
                command = \"/opt/agent\"\n\
                args = [\"--acp\"]\n\
                env = { HOME_DIR = \"~/x\" }\n\
                thinking = \"omitted\"\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();

    assert_eq!(snap.fingerprint, fingerprint(Some(text.as_bytes())));
    assert_eq!(snap.values.link_opener.as_deref(), Some("firefox -P work"));
    assert_eq!(
        snap.values.file_opener.as_deref(),
        Some("code -g {path}:{line}")
    );
    assert_eq!(
        snap.values.worktree_path.as_deref(),
        Some("~/wt/{repo}/{branch}")
    );
    assert_eq!(
        snap.values.command_check_model.as_deref(),
        Some("claude-main/haiku")
    );
    assert_eq!(snap.values.notify, Some(vec!["gate".to_owned()]));
    assert!(!snap.values.update_check);
    assert_eq!(snap.values.default, None);
    assert_eq!(
        snap.values.backends,
        vec![(
            id("main"),
            BackendEntry {
                command: "/opt/agent".into(),
                args: vec!["--acp".into()],
                env: BTreeMap::from([("HOME_DIR".to_owned(), "~/x".to_owned())]),
                thinking: Thinking::Omitted,
            }
        )]
    );
    assert_eq!(snap.values.unresolved, BTreeSet::new());
    let applied = snap.applied.unwrap();
    assert_eq!(
        applied.global.link_opener().unwrap().to_string(),
        "firefox -P work"
    );
    assert!(applied.global.worktree_path().is_some());
    assert!(applied.global.notify().is_some());
    assert_eq!(applied.default, id("main"));
    assert_eq!(
        applied.backends,
        vec![BackendInfo {
            id: id("main"),
            name: "main".into(),
            command: "/opt/agent".into(),
        }]
    );
    assert!(!applied.update_check);
}

#[test]
fn a_named_default_is_shown() {
    let text = "default = \"b\"\n[backends.a]\ncommand = \"x\"\n[backends.b]\ncommand = \"y\"\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();

    assert_eq!(snap.values.default, Some(id("b")));
    assert_eq!(snap.applied.unwrap().default, id("b"));
    let ids: Vec<_> = snap
        .values
        .backends
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(ids, vec![id("a"), id("b")]);
    assert_eq!(snap.values.backends[0].1.thinking, Thinking::Summarized);
    assert_eq!(snap.values.backends[0].1.args, Vec::<String>::new());
}

#[test]
fn an_invalid_setting_is_a_setting_problem() {
    let text = "notify = [\"nope\"]\n[backends.a]\ncommand = \"x\"\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();

    let problem = snap.applied.unwrap_err();
    assert_eq!(problem.at, ProblemAt::Setting("notify"));
    assert!(
        !problem.message.contains("config.toml"),
        "{}",
        problem.message
    );
    assert!(problem.message.contains("nope"), "{}", problem.message);
    assert_eq!(snap.values.notify, Some(vec!["nope".to_owned()]));
    assert_eq!(snap.values.backends.len(), 1);
    assert_eq!(snap.values.backends[0].0, id("a"));
}

#[test]
fn a_missing_default_is_a_backends_problem() {
    let text = "[backends.a]\ncommand = \"x\"\n[backends.b]\ncommand = \"y\"\n";
    assert_eq!(
        problem_of(text),
        ConfigProblem {
            at: ProblemAt::Backends,
            message: "the config file configures several backends but names no default".into(),
        }
    );
}

#[test]
fn an_unknown_default_is_a_backends_problem() {
    let text = "default = \"z\"\n[backends.a]\ncommand = \"x\"\n";
    assert_eq!(
        problem_of(text),
        ConfigProblem {
            at: ProblemAt::Backends,
            message: "the config file names z as the default backend, which it does not configure"
                .into(),
        }
    );
}

#[test]
fn no_backends_is_a_backends_problem() {
    assert_eq!(
        problem_of("[backends]\n"),
        ConfigProblem {
            at: ProblemAt::Backends,
            message: "the config file configures no backend".into(),
        }
    );
}

#[test]
fn an_unknown_key_is_a_file_problem() {
    let text = "colour = \"red\"\nlink_opener = \"firefox\"\nupdate_check = \"yes\"\n\
                [backends.a]\ncommand = \"x\"\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();

    let problem = snap.applied.unwrap_err();
    assert_eq!(problem.at, ProblemAt::File);
    assert!(problem.message.contains("colour"), "{}", problem.message);
    assert!(!problem.message.contains('\n'), "{}", problem.message);
    assert_eq!(snap.values.link_opener.as_deref(), Some("firefox"));
    assert!(snap.values.update_check);
    assert_eq!(snap.values.backends.len(), 1);
}

#[test]
fn values_of_the_wrong_type_are_left_out() {
    let text = "default = 3\nworktree_path = 1\nlink_opener = []\nfile_opener = 2\ncommand_check_model = 5\nnotify = [1]\n\
                update_check = false\n\
                [backends.a]\ncommand = \"x\"\nargs = [1]\nenv = { A = 1, B = \"b\" }\n\
                thinking = \"loud\"\n\
                [backends.b]\nargs = []\n\
                [backends.\"bad/name\"]\ncommand = \"x\"\n\
                [backends.c]\ncommand = 4\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();

    assert_eq!(snap.applied.unwrap_err().at, ProblemAt::File);
    assert_eq!(snap.values.default, None);
    assert_eq!(snap.values.worktree_path, None);
    assert_eq!(snap.values.link_opener, None);
    assert_eq!(snap.values.file_opener, None);
    assert_eq!(snap.values.command_check_model, None);
    assert_eq!(snap.values.notify, None);
    assert!(!snap.values.update_check);
    assert_eq!(
        snap.values.backends,
        vec![(
            id("a"),
            BackendEntry {
                command: "x".into(),
                args: Vec::new(),
                env: BTreeMap::from([("B".to_owned(), "b".to_owned())]),
                thinking: Thinking::Summarized,
            }
        )]
    );
}

#[test]
fn a_backends_value_that_is_no_table_has_no_backends() {
    let snap = snapshot(&path(), Some("backends = 1\n"), &everywhere).unwrap();
    assert_eq!(snap.values.backends, Vec::new());
    assert_eq!(snap.applied.unwrap_err().at, ProblemAt::File);
}

#[test]
fn inline_and_dotted_backends_are_read() {
    let text = "backends.a.command = \"x\"\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();
    assert_eq!(snap.values.backends.len(), 1);

    let text = "backends = { a = { command = \"x\", env = { K = \"v\" } } }\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();
    assert_eq!(
        snap.values.backends[0].1.env,
        BTreeMap::from([("K".to_owned(), "v".to_owned())])
    );
    assert!(snap.applied.is_ok());
}

#[test]
fn a_syntax_error_has_line_and_column() {
    let error = snapshot(&path(), Some("a = 1\nb = \n"), &everywhere).unwrap_err();
    let ConfigFileError::Syntax {
        message,
        line,
        column,
    } = error
    else {
        panic!("not a syntax error: {error:?}");
    };
    assert_eq!(line, 2);
    assert_eq!(column, 5);
    assert!(!message.is_empty());
    assert!(!message.contains('\n'), "{message}");
}

#[test]
fn a_syntax_error_on_the_first_line_is_at_line_one() {
    let error = snapshot(&path(), Some("= 1\n"), &everywhere).unwrap_err();
    assert!(
        matches!(
            error,
            ConfigFileError::Syntax {
                line: 1,
                column: 1,
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn an_unfound_command_is_listed_as_unresolved() {
    let text = "default = \"a\"\n[backends.a]\ncommand = \"here\"\nargs = [\"-v\"]\n\
                env = { K = \"v\" }\nthinking = \"omitted\"\n\
                [backends.b]\ncommand = \"gone\"\n";
    let found = |entry: &BackendConfig| {
        if entry.command == Path::new("here") {
            assert_eq!(entry.args, vec!["-v".to_owned()]);
            assert_eq!(
                entry.env,
                BTreeMap::from([("K".to_owned(), "v".to_owned())])
            );
            assert_eq!(
                entry.thinking,
                partitur_backend_acp::ThinkingDisplay::Omitted
            );
        }
        entry.command == Path::new("here")
    };
    let snap = snapshot(&path(), Some(text), &found).unwrap();

    assert_eq!(snap.values.unresolved, BTreeSet::from([id("b")]));
    assert!(snap.applied.is_ok());
}

#[test]
fn the_fingerprint_tells_contents_apart() {
    let missing = fingerprint(None);
    let empty = fingerprint(Some(b""));
    let one = fingerprint(Some(b"a=1"));

    assert_eq!(missing, Fingerprint::MISSING);
    assert_ne!(empty, Fingerprint::MISSING);
    assert_ne!(one, Fingerprint::MISSING);
    assert_ne!(empty, one);
    assert_eq!(one, fingerprint(Some(b"a=1")));
    assert_ne!(one, fingerprint(Some(b"a=2")));
}

#[test]
fn a_setting_problem_is_the_setting_error() {
    let config = parse(
        "link_opener = \" \"\n[backends.a]\ncommand = \"x\"",
        &path(),
    )
    .unwrap();
    let error = global_settings(&config, &path()).unwrap_err();
    let ConfigError::Setting { source, .. } = &error else {
        panic!("not a setting error: {error:?}");
    };
    assert_eq!(
        problem(&error),
        ConfigProblem {
            at: ProblemAt::Setting("link_opener"),
            message: source.to_string(),
        }
    );
}

#[test]
fn a_file_opener_problem_lies_at_that_setting() {
    let config = parse(
        "file_opener = \"code {nope}\"\n[backends.a]\ncommand = \"x\"",
        &path(),
    )
    .unwrap();
    let error = global_settings(&config, &path()).unwrap_err();
    let ConfigError::Setting { source, .. } = &error else {
        panic!("not a setting error: {error:?}");
    };
    assert_eq!(
        problem(&error),
        ConfigProblem {
            at: ProblemAt::Setting("file_opener"),
            message: source.to_string(),
        }
    );
}

#[test]
fn other_errors_are_file_problems_without_the_path() {
    let io = ConfigError::Io {
        path: path(),
        source: std::io::Error::other("denied"),
    };
    assert_eq!(
        problem(&io),
        ConfigProblem {
            at: ProblemAt::File,
            message: "denied".into(),
        }
    );
    let not_found = ConfigError::CommandNotFound {
        backend: id("a"),
        command: PathBuf::from("agent"),
    };
    assert_eq!(
        problem(&not_found),
        ConfigProblem {
            at: ProblemAt::File,
            message: "the adapter command agent of backend a is not on PATH".into(),
        }
    );
    assert_eq!(
        problem(&ConfigError::NoDefault),
        ConfigProblem {
            at: ProblemAt::File,
            message: "the configuration names no default backend it configures".into(),
        }
    );
}

#[test]
fn hosts_are_shown_and_apply() {
    let text = "[hosts.server]\naddress = \"s\"\n\
                [hosts.host]\naddress = \"host\"\nfile_opener = \"code\"\n";

    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();

    let entry = |address: &str, file_opener: Option<&str>| HostEntry {
        address: address.into(),
        file_opener: file_opener.map(str::to_owned),
    };
    assert_eq!(
        snap.values.hosts,
        [
            (host("host"), entry("host", Some("code"))),
            (host("server"), entry("s", None)),
        ]
    );
    let applied = snap.applied.unwrap();
    let named: Vec<_> = applied.hosts.iter().map(|one| one.host.as_str()).collect();
    assert_eq!(named, ["host", "server"]);
}

#[test]
fn a_wrong_host_lies_at_the_hosts() {
    let text = "[hosts.a]\naddress = \"a b\"\n[hosts.host]\naddress = \"host\"\n\
                [hosts.\"no name\"]\naddress = \"x\"\n[hosts.none]\n";
    let snap = snapshot(&path(), Some(text), &everywhere).unwrap();
    let named: Vec<_> = snap
        .values
        .hosts
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();
    assert_eq!(named, ["a", "host"]);

    assert_eq!(
        problem_of("[hosts.a]\naddress = \"a b\"\n"),
        ConfigProblem {
            at: ProblemAt::Hosts,
            message: "a: its address is not a name or an IP address, with or without a port".into(),
        }
    );
}
