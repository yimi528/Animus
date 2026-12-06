import type {
  CloudEventRecord,
  EventEnvelope,
  LeaseRequest,
  LeaseResponse,
  SyncChannel,
  SyncedAck,
  SyncRequest,
  SyncResponse,
} from "./types.js";

const PRIORITY_TYPES = new Set([
  "memory_updated",
  "conflict_recorded",
  "experience_created",
  "experience_updated",
]);

function channelOf(payloadType: string): SyncChannel {
  return PRIORITY_TYPES.has(payloadType) ? "priority" : "stream";
}

function experienceIdOf(payload: Record<string, unknown>): string | null {
  return typeof payload.experience_id === "string" ? payload.experience_id : null;
}

/**
 * Processes one bidirectional sync round against Cloudflare D1:
 * 1. Deduplicates & validates uploaded pending events.
 * 2. Enforces atomic optimistic locking on `memory_updated` and single-use
 *    resolution constraints on `resolves_conflict_id`.
 * 3. Records immutable `conflict_recorded` events on version mismatch.
 * 4. Pulls authoritative events for `channel` strictly after `since_cloud_seq`.
 */
export async function handleSync(db: D1Database, req: SyncRequest): Promise<SyncResponse> {
  const acked: SyncedAck[] = [];
  const rejected_event_ids: string[] = [];
  const limit = Math.min(Math.max(req.limit ?? 200, 1), 500);

  for (const ev of req.pending_events) {
    if (!ev.event_id || !ev.character_id || !ev.source_device_id || !ev.payload?.type) {
      rejected_event_ids.push(ev.event_id ?? "");
      continue;
    }

    // 1. Idempotent dedup: if already committed, return existing cloud_seq.
    const existing = await db
      .prepare("SELECT cloud_seq FROM cloud_events WHERE event_id = ?1")
      .bind(ev.event_id)
      .first<{ cloud_seq: number }>();

    if (existing) {
      acked.push({ event_id: ev.event_id, cloud_seq: existing.cloud_seq });
      continue;
    }

    const evChannel = channelOf(ev.payload.type);
    const expId = experienceIdOf(ev.payload);
    const payloadJson = JSON.stringify(ev.payload);

    if (ev.payload.type === "memory_updated") {
      const committed = await commitMemoryUpdate(db, ev, evChannel, payloadJson);
      if (committed !== null) {
        acked.push({ event_id: ev.event_id, cloud_seq: committed });
      } else {
        rejected_event_ids.push(ev.event_id);
      }
      continue;
    }

    // Append-only event: insert directly.
    const inserted = await db
      .prepare(
        `INSERT INTO cloud_events (
          event_id, character_id, channel, experience_id,
          occurred_at, source_device_id, payload_json
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        RETURNING cloud_seq`,
      )
      .bind(
        ev.event_id,
        ev.character_id,
        evChannel,
        expId,
        ev.occurred_at,
        ev.source_device_id,
        payloadJson,
      )
      .first<{ cloud_seq: number }>();

    if (inserted) {
      acked.push({ event_id: ev.event_id, cloud_seq: inserted.cloud_seq });
    }
  }

  // Pull new authoritative events for this channel only (independent cursor).
  const pulled = await db
    .prepare(
      `SELECT cloud_seq, event_id, character_id, occurred_at, source_device_id, payload_json
       FROM cloud_events
       WHERE channel = ?1 AND cloud_seq > ?2
       ORDER BY cloud_seq ASC
       LIMIT ?3`,
    )
    .bind(req.channel, req.since_cloud_seq, limit)
    .all<{
      cloud_seq: number;
      event_id: string;
      character_id: string;
      occurred_at: number;
      source_device_id: string;
      payload_json: string;
    }>();

  const remote_events: CloudEventRecord[] = (pulled.results ?? []).map((row) => ({
    cloud_seq: row.cloud_seq,
    event: {
      event_id: row.event_id,
      character_id: row.character_id,
      occurred_at: row.occurred_at,
      source_device_id: row.source_device_id,
      payload: JSON.parse(row.payload_json) as EventEnvelope["payload"],
    },
  }));

  const next_cursor =
    remote_events.length > 0
      ? remote_events[remote_events.length - 1]!.cloud_seq
      : req.since_cloud_seq;

  return {
    channel: req.channel,
    acked,
    rejected_event_ids,
    remote_events,
    next_cursor,
  };
}

/**
 * Atomic optimistic-concurrency commit for `memory_updated`.
 * Returns assigned `cloud_seq` on success, or `null` after recording an
 * immutable `conflict_recorded` event on revision mismatch.
 */
async function commitMemoryUpdate(
  db: D1Database,
  ev: EventEnvelope,
  channel: SyncChannel,
  payloadJson: string,
): Promise<number | null> {
  const layer = String(ev.payload.layer ?? "");
  const baseRevision = Number(ev.payload.base_revision ?? -1);
  const localContent = String(ev.payload.content ?? "");
  const resolvesConflictId =
    typeof ev.payload.resolves_conflict_id === "string"
      ? ev.payload.resolves_conflict_id
      : null;

  // Ensure row exists with revision 0 before conditional update.
  await db
    .prepare(
      `INSERT OR IGNORE INTO memory_revisions (character_id, layer, current_revision)
       VALUES (?1, ?2, 0)`,
    )
    .bind(ev.character_id, layer)
    .run();

  // If resolving a conflict, ensure single-resolution uniqueness first.
  if (resolvesConflictId) {
    const already = await db
      .prepare("SELECT conflict_event_id FROM resolved_conflicts WHERE conflict_event_id = ?1")
      .bind(resolvesConflictId)
      .first();
    if (already) {
      return null;
    }
  }

  // Atomic conditional version advance: only succeeds if current_revision == base_revision.
  const condUpdate = await db
    .prepare(
      `UPDATE memory_revisions
       SET current_revision = ?1 + 1
       WHERE character_id = ?2 AND layer = ?3 AND current_revision = ?1`,
    )
    .bind(baseRevision, ev.character_id, layer)
    .run();

  if ((condUpdate.meta?.changes ?? 0) === 1) {
    const stmts: D1PreparedStatement[] = [];
    if (resolvesConflictId) {
      stmts.push(
        db
          .prepare(
            `INSERT INTO resolved_conflicts (conflict_event_id, resolved_by_event_id, resolved_at)
             VALUES (?1, ?2, ?3)`,
          )
          .bind(resolvesConflictId, ev.event_id, Date.now()),
      );
    }
    stmts.push(
      db
        .prepare(
          `INSERT INTO cloud_events (
            event_id, character_id, channel, experience_id,
            occurred_at, source_device_id, payload_json
          ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6)
          RETURNING cloud_seq`,
        )
        .bind(
          ev.event_id,
          ev.character_id,
          channel,
          ev.occurred_at,
          ev.source_device_id,
          payloadJson,
        ),
    );

    const results = await db.batch(stmts);
    const lastResult = results[results.length - 1];
    const row = (lastResult?.results?.[0] as { cloud_seq?: number } | undefined) ?? undefined;
    return row?.cloud_seq ?? null;
  }

  // Version mismatch: record immutable ConflictRecorded event on cloud ledger.
  const current = await db
    .prepare(
      `SELECT current_revision FROM memory_revisions
       WHERE character_id = ?1 AND layer = ?2`,
    )
    .bind(ev.character_id, layer)
    .first<{ current_revision: number }>();

  const conflictPayload = {
    type: "conflict_recorded",
    layer,
    rejected_event_id: ev.event_id,
    base_revision: baseRevision,
    cloud_revision: current?.current_revision ?? 0,
    local_content: localContent,
  };

  await db
    .prepare(
      `INSERT INTO cloud_events (
        event_id, character_id, channel, experience_id,
        occurred_at, source_device_id, payload_json
      ) VALUES (?1, ?2, 'priority', NULL, ?3, ?4, ?5)`,
    )
    .bind(
      crypto.randomUUID(),
      ev.character_id,
      Date.now(),
      ev.source_device_id,
      JSON.stringify(conflictPayload),
    )
    .run();

  return null;
}

/**
 * Atomic expiring lease acquisition for globally exclusive background tasks
 * (Dreaming, Heartbeat, scheduled reminders; AGENTS.md §7).
 */
export async function handleAcquireLease(
  db: D1Database,
  req: LeaseRequest,
): Promise<LeaseResponse> {
  const now = Date.now();
  const expiresAt = now + Math.max(req.ttl_ms, 1000);

  await db
    .prepare(
      `INSERT INTO task_leases (lease_key, holder_device_id, expires_at)
       VALUES (?1, ?2, ?3)
       ON CONFLICT(lease_key) DO UPDATE SET
         holder_device_id = excluded.holder_device_id,
         expires_at = excluded.expires_at
       WHERE task_leases.expires_at <= ?4 OR task_leases.holder_device_id = excluded.holder_device_id`,
    )
    .bind(req.lease_key, req.device_id, expiresAt, now)
    .run();

  const row = await db
    .prepare("SELECT holder_device_id, expires_at FROM task_leases WHERE lease_key = ?1")
    .bind(req.lease_key)
    .first<{ holder_device_id: string; expires_at: number }>();

  const holder = row?.holder_device_id ?? "";
  const exp = row?.expires_at ?? 0;

  return {
    acquired: holder === req.device_id && exp > now,
    lease_key: req.lease_key,
    holder_device_id: holder,
    expires_at: exp,
  };
}

/**
 * On-demand pull of a single experience's authoritative `stream` events from D1.
 * Used by `experience.open` when the local cache does not yet hold that experience.
 */
export async function handlePullExperienceStream(
  db: D1Database,
  characterId: string,
  experienceId: string,
  limitRaw?: number,
): Promise<{ experience_id: string; events: CloudEventRecord[] }> {
  const limit = Math.min(Math.max(limitRaw ?? 500, 1), 1000);
  const pulled = await db
    .prepare(
      `SELECT cloud_seq, event_id, character_id, occurred_at, source_device_id, payload_json
       FROM cloud_events
       WHERE character_id = ?1 AND experience_id = ?2 AND channel = 'stream'
       ORDER BY cloud_seq ASC
       LIMIT ?3`,
    )
    .bind(characterId, experienceId, limit)
    .all<{
      cloud_seq: number;
      event_id: string;
      character_id: string;
      occurred_at: number;
      source_device_id: string;
      payload_json: string;
    }>();

  const events: CloudEventRecord[] = (pulled.results ?? []).map((row) => ({
    cloud_seq: row.cloud_seq,
    event: {
      event_id: row.event_id,
      character_id: row.character_id,
      occurred_at: row.occurred_at,
      source_device_id: row.source_device_id,
      payload: JSON.parse(row.payload_json) as EventEnvelope["payload"],
    },
  }));

  return { experience_id: experienceId, events };
}
