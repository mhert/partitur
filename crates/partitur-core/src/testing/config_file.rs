//! A recording stand-in for the [`ConfigFile`] port.
//!
//! [`ScriptedConfigFile`] is a cheap handle to a shared list of the calls it received, so a
//! test keeps one clone and hands the other to the code under test. It answers nothing by
//! itself: the test feeds the events it wants to [`App::apply_config_event`](crate::App).

use std::sync::{Arc, Mutex};

use super::locked;
use crate::config_file::{ConfigEdit, ConfigFile, ConfigRequestId, Fingerprint};

/// A call made through the [`ConfigFile`] port, as it was queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigCall {
    /// A [`ConfigFile::read`].
    Read(ConfigRequestId),
    /// A [`ConfigFile::write`] with its edit and the fingerprint it expected.
    Write(ConfigRequestId, ConfigEdit, Fingerprint),
    /// A [`ConfigFile::check_command`] with the command to look for.
    Check(ConfigRequestId, String),
}

/// A [`ConfigFile`] that records its calls and answers none.
#[derive(Debug, Clone, Default)]
pub struct ScriptedConfigFile {
    calls: Arc<Mutex<Vec<ConfigCall>>>,
}

impl ScriptedConfigFile {
    /// A port that was not called yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The calls made so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<ConfigCall> {
        locked(&self.calls).clone()
    }
}

impl ConfigFile for ScriptedConfigFile {
    fn read(&self, request: ConfigRequestId) {
        locked(&self.calls).push(ConfigCall::Read(request));
    }

    fn write(&self, request: ConfigRequestId, edit: ConfigEdit, expected: Fingerprint) {
        locked(&self.calls).push(ConfigCall::Write(request, edit, expected));
    }

    fn check_command(&self, request: ConfigRequestId, command: String) {
        locked(&self.calls).push(ConfigCall::Check(request, command));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_config_file_records_calls_in_order() {
        let port = ScriptedConfigFile::new();
        assert!(port.calls().is_empty());
        let handle = port.clone();
        handle.read(ConfigRequestId(1));
        handle.write(
            ConfigRequestId(2),
            ConfigEdit::UpdateCheck(true),
            Fingerprint(9),
        );
        handle.check_command(ConfigRequestId(3), "agent".into());
        assert_eq!(
            port.calls(),
            vec![
                ConfigCall::Read(ConfigRequestId(1)),
                ConfigCall::Write(
                    ConfigRequestId(2),
                    ConfigEdit::UpdateCheck(true),
                    Fingerprint(9)
                ),
                ConfigCall::Check(ConfigRequestId(3), "agent".into()),
            ]
        );
    }
}
