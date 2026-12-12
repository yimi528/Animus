use rusqlite::params;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{SqliteStore, StorageError};

#[derive(Default, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExperienceQuery {
    pub query: String,
    pub source_device_id: Option<String>,
    pub experience_id: Option<Uuid>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub before: Option<(i64, i64)>,
    pub limit: Option<usize>,
}

impl ExperienceQuery {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.query.chars().count() > 256 || self.query.contains('\0') {
            return Err("Expected up to 256 characters without NUL");
        }
        if matches!((self.since, self.until), (Some(a), Some(b)) if a > b) {
            return Err("since must not be later than until");
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub event_id: String,
    pub experience_id: String,
    pub source_device_id: String,
    pub kind: String,
    pub text: String,
    pub cursor: (i64, i64),
}

impl SqliteStore {
    /// Backfill old ledgers on first use. A transaction advances the derived
    /// index's private local cursor only after all newly arrived events are indexed.
    fn refresh_search(&mut self) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS experience_text USING fts5(
                body, kind UNINDEXED, tokenize='trigram'
             );
             CREATE TABLE IF NOT EXISTS search_progress (
                singleton INTEGER PRIMARY KEY CHECK(singleton=1), last_seq INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS search_tombstones ON events(character_id, experience_id)
                WHERE json_extract(payload_json,'$.type')='event_revoked';
             INSERT INTO experience_text(rowid, body, kind)
             SELECT local_seq, body, kind FROM (
                SELECT local_seq, json_extract(payload_json,'$.type') AS kind,
                CASE json_extract(payload_json,'$.type')
                  WHEN 'input_recorded' THEN
                    CASE WHEN json_extract(payload_json,'$.origin')='user_client'
                         THEN json_extract(payload_json,'$.content') END
                  WHEN 'agent_step_completed' THEN (
                    SELECT group_concat(json_extract(value,'$.text'),char(10))
                    FROM json_each(payload_json,'$.outputs')
                    WHERE json_extract(value,'$.type')='message'
                  )
                  WHEN 'experience_created' THEN json_extract(payload_json,'$.title')
                  WHEN 'experience_updated' THEN json_extract(payload_json,'$.title')
                END AS body
                FROM events
                WHERE local_seq > coalesce((SELECT last_seq FROM search_progress),0)
                  AND experience_id IS NOT NULL
             ) WHERE length(body)>0;
             INSERT OR REPLACE INTO search_progress SELECT 1, coalesce(max(local_seq),0) FROM events;",
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn search_experiences(
        &mut self,
        character: &str,
        query: ExperienceQuery,
    ) -> Result<Vec<SearchHit>, StorageError> {
        self.refresh_search()?;
        let literal = query.query.trim();
        // FTS5 trigram MATCH cannot find one- or two-character Chinese words.
        // The short-query path treats wildcard and operator characters literally too.
        let (predicate, needle) = if literal.chars().count() < 3 {
            ("instr(lower(f.body),lower(?2)) > 0", literal.to_string())
        } else {
            ("f.body MATCH ?2", format!("\"{}\"", literal.replace('"', "\"\"")))
        };
        let sql = format!(
            "SELECT e.event_id,e.experience_id,e.source_device_id,f.kind,f.body,e.occurred_at,e.local_seq
             FROM experience_text f JOIN events e ON f.rowid=e.local_seq
             WHERE e.character_id=?1 AND {predicate} AND e.sync_state!='rejected'
               AND (?3 IS NULL OR e.source_device_id=?3)
               AND (?4 IS NULL OR e.experience_id=?4)
               AND (?5 IS NULL OR e.occurred_at>=?5)
               AND (?6 IS NULL OR e.occurred_at<=?6)
               AND (?7 IS NULL OR (e.occurred_at,e.local_seq)<(?7,?8))
               AND NOT EXISTS (
                 SELECT 1 FROM events r,json_each(r.payload_json,'$.target_event_ids') t
                 WHERE r.character_id=e.character_id AND r.experience_id=e.experience_id
                   AND json_extract(r.payload_json,'$.type')='event_revoked'
                   AND r.sync_state!='rejected' AND t.value=e.event_id
               )
             ORDER BY e.occurred_at DESC,e.local_seq DESC LIMIT ?9"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![
            character, needle, query.source_device_id, query.experience_id.map(|x| x.to_string()),
            query.since, query.until, query.before.map(|v| v.0), query.before.map(|v| v.1),
            query.limit.unwrap_or(40).clamp(1, 100) as i64,
        ], |row| Ok(SearchHit {
            event_id: row.get(0)?,
            experience_id: row.get(1)?,
            source_device_id: row.get(2)?,
            kind: row.get(3)?,
            text: row.get(4)?,
            cursor: (row.get(5)?, row.get(6)?),
        }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
