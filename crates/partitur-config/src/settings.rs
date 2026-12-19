//! The global settings layer the configuration file sets: its top-level `worktree_path`,
//! `link_opener`, `file_opener`, `notify`, `allowed_commands` and `command_check_model`, each
//! validated as the core's settings layer does; an invalid value is an error naming the file and
//! the setting.

use std::path::Path;

use partitur_core::{Level, SettingsLayer};

use super::{Config, ConfigError};

/// The global settings layer `config` sets: its `worktree_path`, `link_opener`, `file_opener`,
/// `notify`, `allowed_commands` and `command_check_model`,
/// each when it has one. `path` is the config file, named in the error.
///
/// # Errors
///
/// Returns [`ConfigError::Setting`] when `worktree_path` is not a valid pattern or `link_opener` or
/// `file_opener` names no program, `file_opener` has a bad placeholder, `notify` names an event
/// that does not exist, an `allowed_commands` entry is not a command pattern or
/// `command_check_model` is not `<backend>/<model>`.
pub fn global_settings(config: &Config, path: &Path) -> Result<SettingsLayer, ConfigError> {
    let mut layer = SettingsLayer::default();
    let keys = [
        ("worktree_path", &config.worktree_path),
        ("link_opener", &config.link_opener),
        ("file_opener", &config.file_opener),
        ("command_check_model", &config.command_check_model),
    ];
    for (key, value) in keys {
        if let Some(value) = value {
            layer
                .set(Level::Global, key, value)
                .map_err(|source| ConfigError::Setting {
                    path: path.to_path_buf(),
                    key,
                    source,
                })?;
        }
    }
    let lists = [
        ("notify", &config.notify),
        ("allowed_commands", &config.allowed_commands),
    ];
    for (key, values) in lists {
        if let Some(values) = values {
            layer
                .set_list(Level::Global, key, values)
                .map_err(|source| ConfigError::Setting {
                    path: path.to_path_buf(),
                    key,
                    source,
                })?;
        }
    }
    Ok(layer)
}
