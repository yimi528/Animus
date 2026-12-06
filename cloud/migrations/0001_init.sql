-- Animus Cloudflare D1 authoritative event ledger, optimistic concurrency
-- revision table, single-resolution conflict guard, and exclusive task leases.

CREATE TABLE IF NOT EXISTS cloud_events (
    cloud_seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id         TEXT    NOT NULL UNIQUE,
    character_id     TEXT    NOT NULL,
    channel          TEXT    NOT NULL CHECK (channel IN ('priority', 'stream')),
    experience_id    TEXT,
    occurred_at      INTEGER NOT NULL,
    source_device_id TEXT    NOT NULL,
    payload_json     TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cloud_events_channel_seq
    ON cloud_events (channel, cloud_seq);

CREATE INDEX IF NOT EXISTS idx_cloud_events_character_seq
    ON cloud_events (character_id, cloud_seq);

CREATE INDEX IF NOT EXISTS idx_cloud_events_exp_stream
    ON cloud_events (character_id, experience_id, channel, cloud_seq);

CREATE TABLE IF NOT EXISTS memory_revisions (
    character_id     TEXT    NOT NULL,
    layer            TEXT    NOT NULL CHECK (layer IN ('self_identity', 'user_long_term', 'user_recent')),
    current_revision INTEGER NOT NULL,
    PRIMARY KEY (character_id, layer)
);

-- Guarantees every ConflictRecorded event can be legitimately resolved at most once.
CREATE TABLE IF NOT EXISTS resolved_conflicts (
    conflict_event_id    TEXT    PRIMARY KEY,
    resolved_by_event_id TEXT    NOT NULL,
    resolved_at          INTEGER NOT NULL
);

-- Lightweight expiring leases for globally exclusive background tasks (Dreaming / Heartbeat).
CREATE TABLE IF NOT EXISTS task_leases (
    lease_key        TEXT    PRIMARY KEY,
    holder_device_id TEXT    NOT NULL,
    expires_at       INTEGER NOT NULL
);
