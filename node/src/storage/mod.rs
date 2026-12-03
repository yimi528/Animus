//! Event persistence, local SQLite atomic ledger, sync metadata wrappers,
//! and online snapshot backups.

mod backup;
pub mod handle;
pub mod paths;
mod schema;
pub mod sqlite;
pub mod types;

pub use handle::StoreHandle;
pub use paths::{DataPaths, resolve_root_from_env};
pub use sqlite::SqliteStore;
pub use types::{AppendOutcome, StorageError, StoredEvent, SyncBatch, SyncState, SyncedAck};
