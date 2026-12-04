use std::fmt;
use std::io;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::{CoreError, EventEnvelope, SyncChannel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    Pending,
    Synced,
    Rejected,
}

impl SyncState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            SyncState::Pending => "pending",
            SyncState::Synced => "synced",
            SyncState::Rejected => "rejected",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self, StorageError> {
        match raw {
            "pending" => Ok(SyncState::Pending),
            "synced" => Ok(SyncState::Synced),
            "rejected" => Ok(SyncState::Rejected),
            other => Err(StorageError::CorruptData(format!(
                "unknown sync_state `{other}`"
            ))),
        }
    }
}

pub(crate) fn channel_as_str(channel: SyncChannel) -> &'static str {
    match channel {
        SyncChannel::Priority => "priority",
        SyncChannel::Stream => "stream",
    }
}

/// Storage-layer wrapper holding sync metadata outside `core::EventEnvelope`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub local_seq: i64,
    pub cloud_seq: Option<u64>,
    pub sync_state: SyncState,
    pub envelope: EventEnvelope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendOutcome {
    Inserted { local_seq: i64 },
    AlreadyExists,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingExperienceSummary {
    pub experience_id: Uuid,
    pub character_id: String,
    pub title: Option<String>,
    pub pending_count: usize,
    pub approx_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedAck {
    pub event_id: Uuid,
    pub cloud_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncBatch {
    pub channel: SyncChannel,
    pub acked: Vec<SyncedAck>,
    pub rejected_event_ids: Vec<Uuid>,
    pub remote_events: Vec<(u64, EventEnvelope)>,
    pub new_cursor: Option<u64>,
}

#[derive(Debug)]
pub enum StorageError {
    Sqlite(rusqlite::Error),
    Io(io::Error),
    Json(serde_json::Error),
    Core(CoreError),
    CorruptData(String),
    ChannelClosed,
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::Sqlite(e) => write!(f, "sqlite error: {e}"),
            StorageError::Io(e) => write!(f, "io error: {e}"),
            StorageError::Json(e) => write!(f, "json serialization error: {e}"),
            StorageError::Core(e) => write!(f, "invalid event: {e}"),
            StorageError::CorruptData(msg) => write!(f, "corrupt ledger data: {msg}"),
            StorageError::ChannelClosed => write!(f, "storage worker thread is shut down"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<rusqlite::Error> for StorageError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<io::Error> for StorageError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for StorageError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<CoreError> for StorageError {
    fn from(value: CoreError) -> Self {
        Self::Core(value)
    }
}
