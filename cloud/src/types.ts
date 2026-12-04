export type SyncChannel = "priority" | "stream";

export type MemoryLayer = "self_identity" | "user_long_term" | "user_recent";

export interface EventEnvelope {
  event_id: string;
  character_id: string;
  occurred_at: number;
  source_device_id: string;
  payload: Record<string, unknown> & { type: string };
}

export interface SyncRequest {
  device_id: string;
  channel: SyncChannel;
  since_cloud_seq: number;
  limit?: number;
  pending_events: EventEnvelope[];
}

export interface SyncedAck {
  event_id: string;
  cloud_seq: number;
}

export interface CloudEventRecord {
  cloud_seq: number;
  event: EventEnvelope;
}

export interface SyncResponse {
  channel: SyncChannel;
  acked: SyncedAck[];
  rejected_event_ids: string[];
  remote_events: CloudEventRecord[];
  next_cursor: number;
}

export interface LeaseRequest {
  lease_key: string;
  device_id: string;
  ttl_ms: number;
}

export interface LeaseResponse {
  acquired: boolean;
  lease_key: string;
  holder_device_id: string;
  expires_at: number;
}
