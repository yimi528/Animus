mod search;
pub use search::{ExperienceQuery, SearchHit};

use std::fs;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::core::{EventEnvelope, EventPayload, SyncChannel};

use super::backup::backup_connection_to;
use super::paths::DataPaths;
use super::schema::{configure_connection, init_schema};
use super::types::{
    AppendOutcome, PendingExperienceSummary, StorageError, StoredEvent, SyncBatch, SyncState,
    channel_as_str,
};

/// Single-writer local SQLite ledger. Owned by the dedicated `animus-sqlite`
/// worker thread via `StoreHandle` in async runtimes.
pub struct SqliteStore {
    conn: Connection,
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct JobHead {
    pub revision: Uuid,
    pub synced: bool,
    pub local_grant: bool,
    pub job: crate::core::jobs::Job,
}

const JOB_EVENTS: &str =
    "SELECT event_id, sync_state, payload_json,
       EXISTS(SELECT 1 FROM local_tool_grants g WHERE g.event_id=events.event_id)
     FROM events
     WHERE character_id=?1 AND sync_state!='rejected'
       AND json_extract(payload_json,'$.type')='job_changed'";

/// Node-local process metadata. Never enqueue commands for cloud sync or replay.
#[derive(serde::Serialize, Debug)]
pub struct TaskSummary {
    pub id: String,
    pub character: Option<String>,
    pub command: String,
    pub started: i64,
    pub finished: Option<i64>,
    pub status: String,
    pub code: Option<i32>,
}

impl SqliteStore {
    pub(super) fn jobs(&self, character: &str) -> Result<Vec<JobHead>, StorageError> {
        let mut stmt = self.conn.prepare(&format!(
            "{JOB_EVENTS} ORDER BY (sync_state='pending') DESC,cloud_seq DESC,local_seq DESC"
        ))?;
        let mut rows = stmt.query([character])?;
        let mut result = Vec::new();
        let mut seen = std::collections::HashSet::new();
        while let Some(row) = rows.next()? {
            let payload = serde_json::from_str::<EventPayload>(&row.get::<_,String>(2)?)?;
            if let EventPayload::JobChanged { job, .. } = payload && seen.insert(job.id) {
                let revision = Uuid::parse_str(&row.get::<_,String>(0)?)
                    .map_err(|e| StorageError::CorruptData(e.to_string()))?;
                result.push(JobHead {
                    revision, synced: row.get::<_,String>(1)? == "synced",
                    local_grant: row.get(3)?, job: *job,
                });
            }
        }
        Ok(result)
    }

    pub(super) fn change_job(&mut self, event: &EventEnvelope) -> Result<bool, StorageError> {
        event.validate()?;
        let EventPayload::JobChanged { job, previous } = &event.payload else { return Ok(false) };
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sql = format!(
            "{JOB_EVENTS} AND json_extract(payload_json,'$.job.id')=?2
             ORDER BY (sync_state='pending') DESC,cloud_seq DESC,local_seq DESC LIMIT 1"
        );
        let current = tx.query_row(&sql, params![event.character_id, job.id.to_string()],
            |row| row.get::<_, String>(0)).optional()?;
        if current != previous.map(|id| id.to_string()) { return Ok(false); }
        let result = Self::insert_batch(&tx, std::slice::from_ref(event))?;
        if result.contains(&AppendOutcome::AlreadyExists) { return Ok(false); }
        // A cloud event alone never authorizes tool execution on this device.
        if job.allow_tools && job.phase == crate::core::jobs::Phase::Ready {
            tx.execute("INSERT INTO local_tool_grants(event_id) VALUES (?1)", [event.event_id.to_string()])?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub(super) fn task_start(&self, id: String, character: Option<String>, command: String) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO task_starts(id,character,command) VALUES (?1,?2,?3)",
            params![id, character, command],
        )?;
        Ok(())
    }

    pub(super) fn task_finish(&self, id: String, status: &str, code: Option<i32>) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO task_finishes(id,status,code) VALUES (?1,?2,?3)",
            params![id, status, code],
        )?;
        Ok(())
    }

    pub(super) fn task_list(&self) -> Result<Vec<TaskSummary>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, character, command, started, finished, coalesce(status,'unknown'), code
             FROM task_starts s LEFT JOIN task_finishes f USING(id)
             ORDER BY s.rowid DESC LIMIT 100",
        )?;
        let rows = stmt.query_map([], |row| Ok(TaskSummary {
            id: row.get(0)?, character: row.get(1)?, command: row.get(2)?,
            started: row.get(3)?, finished: row.get(4)?, status: row.get(5)?, code: row.get(6)?,
        }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn open_in_data_dir(paths: &DataPaths) -> Result<Self, StorageError> {
        paths.ensure_dirs()?;
        Self::open(&paths.ledger_db)
    }

    pub fn open(db_path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let conn = Connection::open(db_path)?;
        configure_connection(&conn)?;
        init_schema(&conn)?;
        Ok(Self { conn })
    }

    pub fn append_local(&mut self, event: &EventEnvelope) -> Result<AppendOutcome, StorageError> {
        event.validate()?;

        let channel = channel_as_str(event.payload.sync_channel());
        let experience_id = event.payload.experience_id().map(|id| id.to_string());
        let payload_json = serde_json::to_string(&event.payload)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO events (
                event_id, character_id, channel, experience_id, occurred_at,
                source_device_id, payload_json, cloud_seq, sync_state
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
            params![
                event.event_id.to_string(),
                event.character_id,
                channel,
                experience_id,
                event.occurred_at,
                event.source_device_id,
                payload_json,
                SyncState::Pending.as_str(),
            ],
        )?;

        let outcome = if inserted == 0 {
            AppendOutcome::AlreadyExists
        } else {
            AppendOutcome::Inserted {
                local_seq: tx.last_insert_rowid(),
            }
        };
        tx.commit()?;
        Ok(outcome)
    }

    /// Check revisions under the same write lock as the append. Waiting for a
    /// model or a desktop editor never holds a transaction open.
    pub(super) fn commit_memory(&mut self, events: &[EventEnvelope]) -> Result<bool, StorageError> {
        let Some(first) = events.first() else { return Ok(false) };
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut state = crate::core::CoreState::new(&first.character_id);
        {
            let mut stmt = tx.prepare(
                "SELECT local_seq,event_id,character_id,occurred_at,source_device_id,
                        payload_json,cloud_seq,sync_state
                 FROM events WHERE character_id=?1 AND channel='priority'
                   AND sync_state!='rejected' AND json_extract(payload_json,'$.type')='memory_updated'
                 ORDER BY (sync_state!='synced'),cloud_seq,local_seq",
            )?;
            for row in stmt.query_map([&first.character_id], map_stored_event)? {
                state.apply_in_place(&row??.envelope);
            }
        }
        for event in events {
            event.validate()?;
            let EventPayload::MemoryUpdated { layer, source, base_revision, .. } = &event.payload
                else { return Ok(false) };
            let doc = state.memory(*layer);
            if event.character_id != first.character_id || doc.revision != *base_revision
                || (doc.locked && *source != crate::core::MemoryUpdateSource::Manual)
            {
                return Ok(false);
            }
            state.apply_in_place(event);
        }
        let inserted = Self::insert_batch(&tx, events)?;
        if inserted.contains(&AppendOutcome::AlreadyExists) {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    /// Validates and atomically appends multiple local pending events in one
    /// `BEGIN IMMEDIATE` transaction. Either all commit or all roll back.
    pub fn append_local_batch(
        &mut self,
        events: &[EventEnvelope],
    ) -> Result<Vec<AppendOutcome>, StorageError> {
        for event in events {
            event.validate()?;
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcomes = Self::insert_batch(&tx, events)?;
        tx.commit()?;
        Ok(outcomes)
    }

    pub(super) fn inbox(&self) -> Result<Vec<InboxItem>, StorageError> {
        let mut stmt = self.conn.prepare(
            "WITH inbox AS (
                SELECT character_id, json_extract(payload_json,'$.message_id') AS message_id,
                       max(json_extract(payload_json,'$.read')) AS is_read
                FROM events WHERE json_extract(payload_json,'$.type')='inbox_receipt'
                  AND sync_state!='rejected'
                GROUP BY character_id, message_id
                HAVING min(json_extract(payload_json,'$.read'))=0
             )
             SELECT e.event_id, e.character_id, e.occurred_at, i.is_read, e.payload_json
             FROM inbox i JOIN events e ON i.message_id=e.event_id AND i.character_id=e.character_id
             WHERE e.sync_state != 'rejected' AND NOT EXISTS (
                SELECT 1 FROM events r, json_each(r.payload_json,'$.target_event_ids') t
                WHERE r.character_id=e.character_id AND r.experience_id=e.experience_id
                  AND json_extract(r.payload_json,'$.type') = 'event_revoked'
                  AND r.sync_state != 'rejected' AND t.value=e.event_id
             )
             ORDER BY e.occurred_at DESC,e.local_seq DESC LIMIT 100",
        )?;
        let mut rows = stmt.query([])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let payload: EventPayload = serde_json::from_str(&row.get::<_, String>(4)?)?;
            if let EventPayload::AgentStepCompleted { outputs, .. } = payload
                && let Some(text) = outputs.into_iter().rev().find_map(|o| match o {
                    crate::core::ModelOutputItem::Message { text } => Some(text),
                    _ => None,
                })
            {
                items.push(InboxItem {
                    id: row.get(0)?, character: row.get(1)?, time: row.get(2)?,
                    read: row.get(3)?, text,
                });
            }
        }
        Ok(items)
    }

    /// Claim a client-generated input ID in the same transaction as the input
    /// and any new experience. A retry returns its original experience ID.
    pub fn accept_chat_input(&mut self, events: &[EventEnvelope]) -> Result<Option<Uuid>, StorageError> {
        for event in events {
            event.validate()?;
        }
        let Some(input) = events.last() else {
            return Err(StorageError::CorruptData("missing chat input".into()));
        };
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior: Option<(String, String, String)> = tx.query_row(
            "SELECT character_id, source_device_id, payload_json FROM events WHERE event_id = ?1",
            [input.event_id.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        ).optional()?;
        if let Some((character, device, payload)) = prior {
            if let (
                EventPayload::InputRecorded { experience_id, origin, content },
                EventPayload::InputRecorded { origin: new_origin, content: new_text, .. }
            ) = (serde_json::from_str(&payload)?, &input.payload)
                && character == input.character_id && device == input.source_device_id
                && &origin == new_origin && &content == new_text {
                return Ok(Some(experience_id));
            }
            return Err(StorageError::CorruptData("chat request ID reused for a different input".into()));
        }
        Self::insert_batch(&tx, events)?;
        tx.commit()?;
        Ok(None)
    }

    fn insert_batch(tx: &rusqlite::Transaction<'_>, events: &[EventEnvelope]) -> Result<Vec<AppendOutcome>, StorageError> {
        let mut outcomes = Vec::with_capacity(events.len());

        for event in events {
            let channel = channel_as_str(event.payload.sync_channel());
            let experience_id = event.payload.experience_id().map(|id| id.to_string());
            let payload_json = serde_json::to_string(&event.payload)?;

            let inserted = tx.execute(
                "INSERT OR IGNORE INTO events (
                    event_id, character_id, channel, experience_id, occurred_at,
                    source_device_id, payload_json, cloud_seq, sync_state
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8)",
                params![
                    event.event_id.to_string(),
                    event.character_id,
                    channel,
                    experience_id,
                    event.occurred_at,
                    event.source_device_id,
                    payload_json,
                    SyncState::Pending.as_str(),
                ],
            )?;

            if inserted == 0 {
                outcomes.push(AppendOutcome::AlreadyExists);
            } else {
                outcomes.push(AppendOutcome::Inserted {
                    local_seq: tx.last_insert_rowid(),
                });
            }
        }

        Ok(outcomes)
    }

    // Read only directory metadata. Older ledgers without job events return an empty list.
    pub(super) fn project_jobs(&self, character: &str) -> Result<Vec<serde_json::Value>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id,title,phase FROM (
                SELECT json_extract(payload_json,'$.job.id') id,
                       json_extract(payload_json,'$.job.title') title,
                       json_extract(payload_json,'$.job.phase') phase,
                       row_number() OVER (
                         PARTITION BY json_extract(payload_json,'$.job.id')
                         ORDER BY (sync_state='pending') DESC,cloud_seq DESC,local_seq DESC
                       ) pos
                FROM events WHERE character_id=?1 AND channel='priority'
                  AND sync_state!='rejected' AND json_extract(payload_json,'$.type')='job_changed'
             ) WHERE pos=1 ORDER BY title"
        )?;
        let rows = stmt.query_map([character], |r| Ok(serde_json::json!({
            "id":r.get::<_,String>(0)?, "title":r.get::<_,String>(1)?, "phase":r.get::<_,String>(2)?,
        })))?;
        Ok(rows.collect::<Result<_,_>>()?)
    }

    pub fn apply_sync_batch(&mut self, batch: &SyncBatch) -> Result<(), StorageError> {
        for (_, event) in &batch.remote_events {
            event.validate()?;
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        for ack in &batch.acked {
            let cloud_seq = to_sqlite_seq(ack.cloud_seq)?;
            tx.execute(
                "UPDATE events SET cloud_seq = ?1, sync_state = ?2 WHERE event_id = ?3",
                params![
                    cloud_seq,
                    SyncState::Synced.as_str(),
                    ack.event_id.to_string()
                ],
            )?;
        }

        for rejected_id in &batch.rejected_event_ids {
            tx.execute(
                "UPDATE events SET sync_state = ?1 WHERE event_id = ?2 AND sync_state = ?3",
                params![
                    SyncState::Rejected.as_str(),
                    rejected_id.to_string(),
                    SyncState::Pending.as_str(),
                ],
            )?;
        }

        for (cloud_seq, event) in &batch.remote_events {
            let seq = to_sqlite_seq(*cloud_seq)?;
            let channel = channel_as_str(event.payload.sync_channel());
            let experience_id = event.payload.experience_id().map(|id| id.to_string());
            let payload_json = serde_json::to_string(&event.payload)?;

            tx.execute(
                "INSERT INTO events (
                    event_id, character_id, channel, experience_id, occurred_at,
                    source_device_id, payload_json, cloud_seq, sync_state
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                ON CONFLICT(event_id) DO UPDATE SET
                    cloud_seq = excluded.cloud_seq,
                    sync_state = excluded.sync_state",
                params![
                    event.event_id.to_string(),
                    event.character_id,
                    channel,
                    experience_id,
                    event.occurred_at,
                    event.source_device_id,
                    payload_json,
                    seq,
                    SyncState::Synced.as_str(),
                ],
            )?;
        }

        if let Some(new_cursor) = batch.new_cursor {
            let cursor_i64 = to_sqlite_seq(new_cursor)?;
            tx.execute(
                "INSERT INTO sync_cursors (channel, last_cloud_seq)
                 VALUES (?1, ?2)
                 ON CONFLICT(channel) DO UPDATE SET
                    last_cloud_seq = MAX(last_cloud_seq, excluded.last_cloud_seq)",
                params![channel_as_str(batch.channel), cursor_i64],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn load_for_fold(&self, character_id: &str) -> Result<Vec<EventEnvelope>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT local_seq, event_id, character_id, occurred_at, source_device_id,
                    payload_json, cloud_seq, sync_state
             FROM events
             WHERE character_id = ?1 AND sync_state != 'rejected'
             ORDER BY
                 CASE WHEN sync_state = 'synced' THEN 0 ELSE 1 END ASC,
                 cloud_seq ASC,
                 local_seq ASC",
        )?;

        let rows = stmt.query_map(params![character_id], map_stored_event)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??.envelope);
        }
        Ok(out)
    }

    pub fn load_experience_stream(
        &self,
        character_id: &str,
        experience_id: Uuid,
    ) -> Result<Vec<EventEnvelope>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT local_seq, event_id, character_id, occurred_at, source_device_id,
                    payload_json, cloud_seq, sync_state
             FROM events
             WHERE character_id = ?1
               AND sync_state != 'rejected'
               AND channel = 'stream'
               AND experience_id = ?2
             ORDER BY
                 CASE WHEN sync_state = 'synced' THEN 0 ELSE 1 END ASC,
                 cloud_seq ASC,
                 local_seq ASC",
        )?;

        let rows = stmt.query_map(
            params![character_id, experience_id.to_string()],
            map_stored_event,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??.envelope);
        }
        Ok(out)
    }

    pub fn list_pending(
        &self,
        channel: SyncChannel,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StorageError> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut stmt = self.conn.prepare(
            "SELECT local_seq, event_id, character_id, occurred_at, source_device_id,
                    payload_json, cloud_seq, sync_state
             FROM events
             WHERE sync_state = 'pending' AND channel = ?1
             ORDER BY local_seq ASC
             LIMIT ?2",
        )?;

        let rows = stmt.query_map(params![channel_as_str(channel), limit_i64], map_stored_event)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Aggregates local pending `stream` events grouped by `experience_id` so the UI
    /// or API can display per-project upload queues with titles and approximate byte sizes.
    pub fn list_pending_experiences(&self) -> Result<Vec<PendingExperienceSummary>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT experience_id, character_id, COUNT(*) AS cnt, SUM(LENGTH(payload_json)) AS bytes
             FROM events
             WHERE sync_state = 'pending'
               AND channel = 'stream'
               AND experience_id IS NOT NULL
             GROUP BY experience_id, character_id
             ORDER BY MAX(occurred_at) DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            let exp_str: String = row.get(0)?;
            let character_id: String = row.get(1)?;
            let cnt: i64 = row.get(2)?;
            let bytes: i64 = row.get(3)?;
            Ok((exp_str, character_id, cnt, bytes))
        })?;

        let mut out = Vec::new();
        for row in rows {
            let (exp_str, character_id, cnt, bytes) = row?;
            let experience_id = Uuid::parse_str(&exp_str).map_err(|_| {
                StorageError::CorruptData(format!("invalid experience_id `{exp_str}`"))
            })?;
            let title = self.lookup_experience_title(&character_id, experience_id)?;
            out.push(PendingExperienceSummary {
                experience_id,
                character_id,
                title,
                pending_count: usize::try_from(cnt).unwrap_or(0),
                approx_bytes: usize::try_from(bytes).unwrap_or(0),
            });
        }
        Ok(out)
    }

    pub(super) fn usage(&self, entry: Option<crate::runtime::usage::Usage>)
        -> Result<Vec<crate::runtime::usage::Totals>, StorageError>
    {
        use crate::runtime::usage::Totals;
        if let Some(row) = entry {
            let as_sql = |n: Option<u64>| n.map(|v| v.min(i64::MAX as u64) as i64);
            self.conn.execute(
                "INSERT INTO model_usage(requested,model,input,cached,output,cost_nanos)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![row.requested, row.model, as_sql(row.input), as_sql(row.cached), as_sql(row.output), as_sql(row.cost_nanos)],
            )?;
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT model, count(*), sum(requested!=model), coalesce(sum(input),0),
                    coalesce(sum(cached),0), coalesce(sum(output),0),
                    coalesce(sum(cost_nanos),0), sum(input IS NULL), sum(cost_nanos IS NULL),
                    coalesce(sum(input) FILTER (WHERE cost_nanos IS NULL),0),
                    coalesce(sum(cached) FILTER (WHERE cost_nanos IS NULL),0),
                    coalesce(sum(output) FILTER (WHERE cost_nanos IS NULL),0)
             FROM model_usage WHERE month=strftime('%Y-%m','now') GROUP BY model ORDER BY model",
        )?;
        let rows = stmt.query_map([], |r| Ok(Totals {
            model: r.get(0)?, calls: r.get::<_, i64>(1)? as u64, redirected: r.get::<_, i64>(2)? as u64,
            input: r.get::<_, i64>(3)? as u64, cached: r.get::<_, i64>(4)? as u64, output: r.get::<_, i64>(5)? as u64,
            cost_nanos: r.get::<_, i64>(6)? as u64,
            unreported: r.get::<_, i64>(7)? as u64, unpriced: r.get::<_, i64>(8)? as u64,
            outstanding: [r.get::<_, i64>(9)? as u64, r.get::<_, i64>(10)? as u64, r.get::<_, i64>(11)? as u64],
        }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Lists local pending `stream` events belonging exclusively to the requested
    /// `experience_ids` set, preserving local chronological order.
    pub fn list_pending_stream_for_experiences(
        &self,
        experience_ids: &[Uuid],
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StorageError> {
        if experience_ids.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: std::collections::HashSet<Uuid> = experience_ids.iter().copied().collect();
        let all_pending = self.list_pending(SyncChannel::Stream, usize::MAX)?;
        let out = all_pending
            .into_iter()
            .filter(|ev| {
                ev.envelope
                    .payload
                    .experience_id()
                    .is_some_and(|id| wanted.contains(&id))
            })
            .take(limit)
            .collect();
        Ok(out)
    }

    pub(super) fn log_approval(&self, entry: serde_json::Value) -> Result<(), StorageError> {
        self.conn.execute("INSERT INTO approval_log(entry) VALUES (?1)", [entry.to_string()])?;
        Ok(())
    }

    pub(super) fn recent_approvals(&self) -> Result<Vec<serde_json::Value>, StorageError> {
        let mut stmt = self.conn.prepare("SELECT entry FROM approval_log ORDER BY seq DESC LIMIT 100")?;
        let mut rows = stmt.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
        }
        Ok(result)
    }

    fn lookup_experience_title(
        &self,
        character_id: &str,
        experience_id: Uuid,
    ) -> Result<Option<String>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload_json FROM events
             WHERE character_id = ?1
               AND experience_id = ?2
               AND channel = 'priority'
               AND sync_state != 'rejected'
             ORDER BY local_seq DESC",
        )?;
        let rows = stmt.query_map(params![character_id, experience_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?;
        for row in rows {
            let raw = row?;
            if let Ok(payload) = serde_json::from_str::<crate::core::EventPayload>(&raw) {
                match payload {
                    crate::core::EventPayload::ExperienceUpdated {
                        title: Some(t), ..
                    }
                    | crate::core::EventPayload::ExperienceCreated {
                        title: Some(t), ..
                    } => return Ok(Some(t)),
                    _ => {}
                }
            }
        }
        Ok(None)
    }

    pub(super) fn append_file(&mut self, part: FileChunk) -> Result<i64, StorageError> {
        use std::io::Read;
        use sha2::{Digest, Sha256};
        let FileChunk { sender, name, digest, size, offset, bytes } = part;
        let invalid = || StorageError::CorruptData("Invalid transfer offset, size or digest".into());
        if !(0..=134217728).contains(&size) || !(0..=size).contains(&offset)
            || bytes.len() > 1048576 || (bytes.is_empty() && size != 0)
            || offset + bytes.len() as i64 > size
            || digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM peer_files WHERE id IN
            (SELECT file_id FROM file_progress WHERE touched < unixepoch()-86400)", [])?;
        let prior = tx.query_row(
            "SELECT f.id, length(f.content), p.received FROM peer_files f
             LEFT JOIN file_progress p ON p.file_id=f.id
             WHERE f.sender=?1 AND f.name=?2 AND f.digest=?3",
            params![sender, name, digest],
            |r| Ok((r.get::<_,i64>(0)?, r.get::<_,i64>(1)?, r.get::<_,Option<i64>>(2)?)),
        ).optional()?;
        let id = match prior {
            Some((_, total, _)) if total != size => return Err(invalid()),
            Some((_, _, None)) => return Ok(size),
            Some((_, _, Some(received))) if received != offset => return Ok(received),
            Some((id, _, _)) => id,
            None if offset != 0 => return Ok(0),
            None => {
                let inserted = tx.execute(
                    "INSERT INTO peer_files(sender,name,digest,content)
                     SELECT ?1,?2,?3,zeroblob(?4) WHERE (SELECT count(*) FROM peer_files)<128
                     AND (SELECT coalesce(sum(length(content)),0) FROM peer_files)+?4<=536870912",
                    params![sender,name,digest,size],
                )?;
                if inserted == 0 { return Err(StorageError::CorruptData("File storage full".into())); }
                let id = tx.last_insert_rowid();
                tx.execute("INSERT INTO file_progress(file_id,received) VALUES (?1,0)", [id])?;
                id
            }
        };
        let next = offset + bytes.len() as i64;
        if !bytes.is_empty() {
            let mut blob = tx.blob_open("main", "peer_files", "content", id, false)?;
            blob.write_at(&bytes, offset as usize)?;
        }
        if next == size {
            let mut hash = Sha256::new();
            if size != 0 {
                let mut blob = tx.blob_open("main", "peer_files", "content", id, true)?;
                let mut buffer = vec![0; 65536];
                loop {
                    let n = blob.read(&mut buffer)?;
                    if n == 0 { break; }
                    hash.update(&buffer[..n]);
                }
            }
            let computed: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if computed != digest {
                tx.execute("DELETE FROM peer_files WHERE id=?1", [id])?;
                tx.commit()?;
                return Err(invalid());
            }
            tx.execute("DELETE FROM file_progress WHERE file_id=?1", [id])?;
        } else {
            tx.execute("UPDATE file_progress SET received=?2,touched=unixepoch() WHERE file_id=?1",
                params![id,next])?;
        }
        tx.commit()?;
        Ok(next)
    }

    pub(super) fn receive_file(&mut self, sender: &str, name: &str, content: &[u8]) -> Result<bool, StorageError> {
        use sha2::{Digest, Sha256};
        let digest: String = Sha256::digest(content).iter().map(|b| format!("{b:02x}")).collect();
        let size = content.len() as i64;
        self.append_file(FileChunk {
            sender: sender.into(), name: name.into(), size, offset: 0,
            digest, bytes: content.to_vec(),
        }).map(|n| n == size)
    }

    pub(super) fn files(&self) -> Result<Vec<PeerFile>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id,sender,name,digest,length(content) FROM peer_files
             WHERE id NOT IN (SELECT file_id FROM file_progress) ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], |row| Ok(PeerFile {
            id: row.get(0)?, sender: row.get(1)?, name: row.get(2)?,
            digest: row.get(3)?, size: row.get(4)?,
        }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(super) fn file_content(&self, id: i64, offset: i64, recipient: Option<String>) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.conn.query_row(
            "SELECT CASE WHEN length(content)=0 THEN zeroblob(0) ELSE substr(content,?2+1,1048576) END
             FROM peer_files WHERE id=?1 AND ?2 BETWEEN 0 AND length(content)
             AND (?3 IS NULL OR sender='out:'||?3)
             AND id NOT IN (SELECT file_id FROM file_progress)",
            params![id, offset, recipient], |row| row.get(0),
        ).optional()?)
    }

    pub(super) fn delete_file(&self, id: i64) -> Result<bool, StorageError> {
        Ok(self.conn.execute("DELETE FROM peer_files WHERE id=?1", [id])? > 0)
    }

    pub fn get_cursor(&self, channel: SyncChannel) -> Result<u64, StorageError> {
        let raw: Option<i64> = self
            .conn
            .query_row(
                "SELECT last_cloud_seq FROM sync_cursors WHERE channel = ?1",
                params![channel_as_str(channel)],
                |row| row.get(0),
            )
            .optional()?;

        match raw {
            None => Ok(0),
            Some(v) => u64::try_from(v)
                .map_err(|_| StorageError::CorruptData(format!("negative cursor value {v}"))),
        }
    }

    pub(super) fn media_root(&self) -> Option<std::path::PathBuf> {
        let path = Path::new(self.conn.path()?);
        path.parent().map(|p| p.join("media"))
    }

    pub fn backup_to(&self, dest_path: &Path) -> Result<(), StorageError> {
        backup_connection_to(&self.conn, dest_path)
    }

    pub(super) fn diagnostics(&self, rates: &str) -> Result<serde_json::Value, StorageError> {
        let pending = self.conn.query_row(
            "SELECT count(*) FROM events WHERE sync_state='pending'", [], |row| row.get::<_,i64>(0),
        )?;
        let metered = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='model_usage')",
            [], |r| r.get::<_,bool>(0),
        )?;
        let usage = if metered {
            self.conn.query_row(
                "WITH priced AS (
                   SELECT m.input + m.output AS tokens,
                     coalesce(m.cost_nanos,
                       (m.input - m.cached)*json_extract(rate.value,'$.input') +
                       m.cached*json_extract(rate.value,'$.cached') +
                       m.output*json_extract(rate.value,'$.output')) AS estimate
                   FROM model_usage m LEFT JOIN json_each(?1) rate ON rate.key=m.model
                   WHERE m.month=strftime('%Y-%m','now')
                 )
                 SELECT count(*), coalesce(sum(tokens),0), coalesce(sum(estimate),0),
                        coalesce(sum(estimate IS NULL),0) FROM priced",
                [rates], |r| Ok(serde_json::json!({
                    "calls":r.get::<_,i64>(0)?, "tokens":r.get::<_,i64>(1)?,
                    "cost_nanos":r.get::<_,i64>(2)?, "unknown":r.get::<_,i64>(3)?,
                })),
            )?
        } else { serde_json::Value::Null };
        Ok(serde_json::json!({"pending":pending,"usage":usage}))
    }
}

#[derive(serde::Serialize, Debug)]
pub struct InboxItem {
    pub id: String,
    pub character: String,
    pub time: i64,
    pub read: bool,
    pub text: String,
}

fn to_sqlite_seq(seq: u64) -> Result<i64, StorageError> {
    i64::try_from(seq).map_err(|_| StorageError::CorruptData(format!("cloud_seq overflow: {seq}")))
}

pub struct FileChunk {
    pub sender: String,
    pub name: String,
    pub digest: String,
    pub size: i64,
    pub offset: i64,
    pub bytes: Vec<u8>,
}

#[derive(Debug, serde::Serialize)]
pub struct PeerFile {
    pub id: i64,
    pub sender: String,
    pub name: String,
    pub digest: String,
    pub size: i64,
}

fn map_stored_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<StoredEvent, StorageError>> {
    let local_seq: i64 = row.get(0)?;
    let event_id_str: String = row.get(1)?;
    let character_id: String = row.get(2)?;
    let occurred_at: i64 = row.get(3)?;
    let source_device_id: String = row.get(4)?;
    let payload_json: String = row.get(5)?;
    let cloud_seq_raw: Option<i64> = row.get(6)?;
    let sync_state_raw: String = row.get(7)?;

    let parsed = (|| -> Result<StoredEvent, StorageError> {
        let event_id = Uuid::parse_str(&event_id_str)
            .map_err(|e| StorageError::CorruptData(format!("invalid event_id: {e}")))?;
        let payload: EventPayload = serde_json::from_str(&payload_json)?;
        let cloud_seq = match cloud_seq_raw {
            None => None,
            Some(v) => Some(u64::try_from(v).map_err(|_| {
                StorageError::CorruptData(format!("negative cloud_seq: {v}"))
            })?),
        };
        let sync_state = SyncState::parse(&sync_state_raw)?;
        Ok(StoredEvent {
            local_seq,
            cloud_seq,
            sync_state,
            envelope: EventEnvelope {
                event_id,
                character_id,
                occurred_at,
                source_device_id,
                payload,
            },
        })
    })();

    Ok(parsed)
}
