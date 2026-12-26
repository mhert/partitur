//! Persistence of Partitur sessions and settings on the local disk, the files attached to
//! prompts, and the reads of the local file system the [`Files`](partitur_core::Files) port
//! asks for.

pub mod attachments;
pub mod file_store;
pub mod files;
pub mod lock;
pub mod paths;
pub mod project_file;
pub mod search;
mod search_match;
mod search_text;
mod settings_file;
pub mod toml_text;
pub mod writer;

pub use attachments::DiskAttachments;
pub use file_store::{FileStore, write_durably, write_privately};
pub use files::DiskFiles;
pub use lock::{DataLock, LockError};
pub use paths::StatePaths;
pub use project_file::DiskProjectSettingsFile;
pub use search::DiskSearch;
pub use settings_file::{SETTINGS_TEMPLATE, SettingsParseError, parse_settings};
pub use writer::{BackfillTrigger, FileWriter, QueuedStore};
