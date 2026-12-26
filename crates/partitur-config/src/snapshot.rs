//! Snapshots of `config.toml`: what the settings dialog shows of the file and what the running
//! app applies when the file is valid.
//!
//! [`snapshot`] reads the file's text twice. As a TOML document it gives the
//! [`ConfigValues`], leniently: every key that has the right type, so that the dialog still
//! shows a file Partitur refuses. Validated as [`Config::load`] validates a file, it gives the
//! [`AppliedConfig`], or the [`ConfigProblem`] that keeps the file from applying
//! ([`problem`]). [`fingerprint`] tells the file's contents apart, to notice that it changed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use partitur_backend_acp::ThinkingDisplay;
use partitur_core::{
    AppliedConfig, BackendEntry, BackendId, ConfigFileError, ConfigProblem, ConfigSnapshot,
    ConfigValues, Fingerprint, HostEntry, HostId, ProblemAt, Thinking,
};
use partitur_store::toml_text::{fingerprint, syntax};
use toml_edit::{DocumentMut, Item, TableLike};

use super::file::parse;
use super::{BackendConfig, Config, ConfigError, global_settings, hosts, listing, update_check};

/// The snapshot of the file at `path` with the text `text`; `None` is a file that does not
/// exist, which shows no backends and applies [`Config::builtin`].
///
/// A text that is valid TOML always gives a snapshot: its values are every key with the right
/// type, and it applies unless it fails the validation of [`Config::load`] or
/// [`global_settings`], in which case `applied` holds the [`problem`]. `found` tells whether a
/// backend's command can be found; the backends it cannot find are `unresolved`.
///
/// # Errors
///
/// Returns [`ConfigFileError::Syntax`] when `text` is not valid TOML, with the line and column
/// (both counted from one) the parser objected at.
pub fn snapshot(
    path: &Path,
    text: Option<&str>,
    found: &dyn Fn(&BackendConfig) -> bool,
) -> Result<ConfigSnapshot, ConfigFileError> {
    let Some(text) = text else {
        return Ok(ConfigSnapshot {
            path: path.to_path_buf(),
            fingerprint: Fingerprint::MISSING,
            values: ConfigValues {
                worktree_path: None,
                link_opener: None,
                file_opener: None,
                command_check_model: None,
                notify: None,
                update_check: true,
                default: None,
                backends: Vec::new(),
                unresolved: BTreeSet::new(),
                hosts: Vec::new(),
            },
            applied: apply(&Config::builtin(), path).map_err(|error| problem(&error)),
        });
    };
    let doc: DocumentMut = text.parse().map_err(|error| syntax(text, &error))?;
    let applied = parse(text, path)
        .and_then(|config| apply(&config, path))
        .map_err(|error| problem(&error));
    Ok(ConfigSnapshot {
        path: path.to_path_buf(),
        fingerprint: fingerprint(Some(text.as_bytes())),
        values: values(&doc, found),
        applied,
    })
}

/// The problem `error` is to the settings dialog: an invalid setting lies at that setting; no
/// backends, an unknown default and a missing one lie at the backends; a host that cannot be used
/// lies at the hosts, and the message names it; everything else, such
/// as an unknown key or a value of the wrong type, at the file. The message leaves out the
/// file's path: for a setting it is why the value is invalid, for a parse error the parser's
/// message without the excerpt of the file.
#[must_use]
pub fn problem(error: &ConfigError) -> ConfigProblem {
    let (at, message) = match error {
        ConfigError::Setting { key, source, .. } => (ProblemAt::Setting(key), source.to_string()),
        ConfigError::NoBackends { .. } => (
            ProblemAt::Backends,
            "the config file configures no backend".to_owned(),
        ),
        ConfigError::UnknownDefault { default, .. } => (
            ProblemAt::Backends,
            format!(
                "the config file names {default} as the default backend, which it does not \
                 configure"
            ),
        ),
        ConfigError::MissingDefault { .. } => (
            ProblemAt::Backends,
            "the config file configures several backends but names no default".to_owned(),
        ),
        ConfigError::Host { host, source, .. } => (ProblemAt::Hosts, format!("{host}: {source}")),
        ConfigError::Parse { source, .. } => (ProblemAt::File, source.message().to_owned()),
        ConfigError::Io { source, .. } => (ProblemAt::File, source.to_string()),
        ConfigError::CommandNotFound { .. } | ConfigError::NoDefault => {
            (ProblemAt::File, error.to_string())
        }
    };
    ConfigProblem { at, message }
}

/// What the core runs with under `config`, read from the file at `path`.
fn apply(config: &Config, path: &Path) -> Result<AppliedConfig, ConfigError> {
    let global = global_settings(config, path)?;
    let (backends, default) = listing(config)?;
    Ok(AppliedConfig {
        global,
        backends,
        default,
        update_check: update_check(config),
        hosts: hosts(config, path)?,
    })
}

/// The values of the document `doc`: every key with the right type, the backends and hosts in id order
/// and those whose command `found` cannot find as unresolved.
fn values(doc: &DocumentMut, found: &dyn Fn(&BackendConfig) -> bool) -> ConfigValues {
    let string = |key: &str| doc.get(key).and_then(Item::as_str).map(str::to_owned);
    let backends: BTreeMap<BackendId, BackendEntry> = doc
        .get("backends")
        .and_then(Item::as_table_like)
        .map(|table| {
            table
                .iter()
                .filter_map(|(name, item)| {
                    let id = BackendId::try_from(name).ok()?;
                    Some((id, backend(item.as_table_like()?)?))
                })
                .collect()
        })
        .unwrap_or_default();
    let hosts: BTreeMap<HostId, HostEntry> = doc
        .get("hosts")
        .and_then(Item::as_table_like)
        .map(|table| {
            table
                .iter()
                .filter_map(|(name, item)| {
                    let id = HostId::try_from(name).ok()?;
                    Some((id, host(item.as_table_like()?)?))
                })
                .collect()
        })
        .unwrap_or_default();
    let unresolved = backends
        .iter()
        .filter(|(_, entry)| !found(&backend_config(entry)))
        .map(|(id, _)| id.clone())
        .collect();
    ConfigValues {
        worktree_path: string("worktree_path"),
        link_opener: string("link_opener"),
        file_opener: string("file_opener"),
        command_check_model: string("command_check_model"),
        notify: doc.get("notify").and_then(strings),
        update_check: doc.get("update_check").and_then(Item::as_bool) != Some(false),
        default: string("default").and_then(|name| BackendId::try_from(name.as_str()).ok()),
        backends: backends.into_iter().collect(),
        unresolved,
        hosts: hosts.into_iter().collect(),
    }
}

/// The host the table `table` spells, when it has a string `address`; its file opener only when that
/// is a string.
fn host(table: &dyn TableLike) -> Option<HostEntry> {
    let string = |key: &str| table.get(key).and_then(Item::as_str).map(str::to_owned);
    Some(HostEntry {
        address: string("address")?,
        file_opener: string("file_opener"),
    })
}

/// The backend the table `table` spells, when it has a string `command`; its other keys only
/// when they have the right type.
fn backend(table: &dyn TableLike) -> Option<BackendEntry> {
    let command = table.get("command").and_then(Item::as_str)?.to_owned();
    let env = table
        .get("env")
        .and_then(Item::as_table_like)
        .map(|env| {
            env.iter()
                .filter_map(|(name, value)| Some((name.to_owned(), value.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    let thinking = match table.get("thinking").and_then(Item::as_str) {
        Some("omitted") => Thinking::Omitted,
        _ => Thinking::Summarized,
    };
    Some(BackendEntry {
        command,
        args: table.get("args").and_then(strings).unwrap_or_default(),
        env,
        thinking,
    })
}

/// The list of strings `item` is, when it is an array of strings only.
fn strings(item: &Item) -> Option<Vec<String>> {
    item.as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

/// `entry` as the resolution takes it.
fn backend_config(entry: &BackendEntry) -> BackendConfig {
    BackendConfig {
        command: PathBuf::from(&entry.command),
        args: entry.args.clone(),
        env: entry.env.clone(),
        thinking: match entry.thinking {
            Thinking::Summarized => ThinkingDisplay::Summarized,
            Thinking::Omitted => ThinkingDisplay::Omitted,
        },
    }
}

#[cfg(test)]
mod tests;
