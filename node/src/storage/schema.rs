use rusqlite::Connection;

use super::types::StorageError;

pub(crate) fn configure_connection(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    Ok(())
}

pub(crate) fn init_schema(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS approval_log (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            entry TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS events (
            local_seq        INTEGER PRIMARY KEY AUTOINCREMENT,
            event_id         TEXT    NOT NULL UNIQUE,
            character_id     TEXT    NOT NULL,
            channel          TEXT    NOT NULL CHECK (channel IN ('priority', 'stream')),
            experience_id    TEXT,
            occurred_at      INTEGER NOT NULL,
            source_device_id TEXT    NOT NULL,
            payload_json     TEXT    NOT NULL,
            cloud_seq        INTEGER UNIQUE,
            sync_state       TEXT    NOT NULL CHECK (sync_state IN ('pending', 'synced', 'rejected'))
        );

        CREATE INDEX IF NOT EXISTS idx_inbox ON events(character_id,json_extract(payload_json,'$.message_id'))
            WHERE json_extract(payload_json,'$.type')='inbox_receipt';
        CREATE INDEX IF NOT EXISTS idx_revocations ON events(character_id, experience_id)
            WHERE json_extract(payload_json, '$.type') = 'event_revoked';

        CREATE INDEX IF NOT EXISTS idx_events_character_experience_seq
            ON events (character_id, experience_id, cloud_seq, local_seq);

        CREATE TABLE IF NOT EXISTS model_usage (
            id INTEGER PRIMARY KEY,
            month TEXT NOT NULL DEFAULT (strftime('%Y-%m','now')),
            requested TEXT NOT NULL,
            model TEXT NOT NULL,
            input INTEGER,
            cached INTEGER,
            output INTEGER,
            cost_nanos INTEGER
        );
        CREATE INDEX IF NOT EXISTS model_usage_month ON model_usage(month, model);

        CREATE INDEX IF NOT EXISTS idx_events_character_sync_state
            ON events (character_id, sync_state, channel, local_seq);

        CREATE TABLE IF NOT EXISTS peer_files (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            sender TEXT NOT NULL,
            name TEXT NOT NULL,
            digest TEXT NOT NULL,
            content BLOB NOT NULL,
            UNIQUE(sender, name, digest)
        );

        CREATE TABLE IF NOT EXISTS file_progress (
            file_id INTEGER PRIMARY KEY REFERENCES peer_files(id) ON DELETE CASCADE,
            received INTEGER NOT NULL,
            touched INTEGER NOT NULL DEFAULT (unixepoch())
        );

        CREATE INDEX IF NOT EXISTS idx_events_sync_state
            ON events (sync_state, channel, local_seq);

        CREATE TABLE IF NOT EXISTS local_tool_grants (
            event_id TEXT PRIMARY KEY REFERENCES events(event_id)
        );
        CREATE INDEX IF NOT EXISTS job_changes ON events(character_id,json_extract(payload_json,'$.job.id'))
            WHERE json_extract(payload_json,'$.type')='job_changed';
        CREATE TABLE IF NOT EXISTS task_starts (
            id TEXT PRIMARY KEY,
            character TEXT,
            command TEXT NOT NULL,
            started INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER))
        );
        CREATE TABLE IF NOT EXISTS task_finishes (
            id TEXT PRIMARY KEY REFERENCES task_starts(id),
            status TEXT NOT NULL,
            code INTEGER,
            finished INTEGER NOT NULL DEFAULT (CAST(unixepoch('subsec') * 1000 AS INTEGER))
        );

        CREATE TABLE IF NOT EXISTS sync_cursors (
            channel        TEXT    PRIMARY KEY CHECK (channel IN ('priority', 'stream')),
            last_cloud_seq INTEGER NOT NULL
        );",
    )?;
    Ok(())
}
