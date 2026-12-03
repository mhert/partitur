//! The global settings layer the configuration file sets: its top-level `worktree_path`,
//! `link_opener`, `file_opener` and `notify`, each validated as the core's settings layer does, an
//! invalid value stopping the start with an error naming the file.

use std::path::Path;

use partitur_core::{Level, SettingsLayer};

use super::{Config, ConfigError};

/// The global settings layer `config` sets: its `worktree_path`, `link_opener`, `file_opener` and
/// `notify`,
/// each when it has one. `path` is the config file, named in the error.
///
/// # Errors
///
/// Returns [`ConfigError::Setting`] when `worktree_path` is not a valid pattern or
/// `link_opener` or `file_opener` names no program, `file_opener` has a bad placeholder or `notify` names an event that does not exist.
pub fn global_settings(config: &Config, path: &Path) -> Result<SettingsLayer, ConfigError> {
    let mut layer = SettingsLayer::default();
    let keys = [
        ("worktree_path", &config.worktree_path),
        ("link_opener", &config.link_opener),
        ("file_opener", &config.file_opener),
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
    if let Some(names) = &config.notify {
        layer
            .set_list(Level::Global, "notify", names)
            .map_err(|source| ConfigError::Setting {
                path: path.to_path_buf(),
                key: "notify",
                source,
            })?;
    }
    Ok(layer)
}
