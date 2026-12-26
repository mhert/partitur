//! The Agent Client Protocol backend that drives external AI coding agents.

mod agent;
mod connection;
mod delivery;
mod map;
mod permissions;
mod protocol;
mod runtime;

pub use agent::AgentKind;
#[doc(hidden)]
pub use agent::copilot::INSTRUCTIONS_DIRS_VAR;
pub use runtime::{
    ADAPTER_COMMAND, ADAPTER_PACKAGE, AcpBackend, AcpConfig, AcpError, INSTRUCTIONS_FILE,
    Reconfigurer, Resolution, ThinkingDisplay, prepare_instructions,
};
