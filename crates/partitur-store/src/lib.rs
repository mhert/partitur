//! Persistence of Partitur sessions and settings on the local disk, and the reads of the
//! local file system the [`Files`](partitur_core::Files) port asks for.

pub mod file_store;
pub mod files;
pub mod lock;
pub mod paths;
pub mod search;
mod search_match;
mod search_text;
mod settings_file;
pub mod writer;

pub use file_store::FileStore;
pub use files::DiskFiles;
pub use lock::{DataLock, LockError};
pub use paths::StatePaths;
pub use search::DiskSearch;
pub use search_text::SEARCH_HEADER;
pub use writer::{FileWriter, QueuedStore};
