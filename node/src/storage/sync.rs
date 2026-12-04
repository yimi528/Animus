use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::core::{EventEnvelope, SyncChannel};

use super::handle::StoreHandle;
use super::types::{SyncBatch, SyncedAck};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRoundReport {
    pub channel: SyncChannel,
    pub pushed_count: usize,
    pub acked_count: usize,
    pub rejected_count: usize,
    pub pulled_count: usize,
    pub next_cursor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LeaseStatus {
    pub acquired: bool,
    pub lease_key: String,
    pub holder_device_id: String,
    pub expires_at: i64,
}

#[derive(Debug, Serialize)]
struct SyncRequestWire<'a> {
    device_id: &'a str,
    channel: &'static str,
    since_cloud_seq: u64,
    limit: usize,
    pending_events: &'a [EventEnvelope],
}

#[derive(Debug, Deserialize)]
struct SyncedAckWire {
    event_id: Uuid,
    cloud_seq: u64,
}

#[derive(Debug, Deserialize)]
struct CloudEventRecordWire {
    cloud_seq: u64,
    event: EventEnvelope,
}

#[derive(Debug, Deserialize)]
struct SyncResponseWire {
    acked: Vec<SyncedAckWire>,
    rejected_event_ids: Vec<Uuid>,
    remote_events: Vec<CloudEventRecordWire>,
    next_cursor: u64,
}

#[derive(Debug, Serialize)]
struct LeaseRequestWire<'a> {
    lease_key: &'a str,
    device_id: &'a str,
    ttl_ms: u64,
}

/// HTTP client for the Cloudflare Workers + D1 authoritative ledger.
/// All sync mutations apply to local SQLite atomically via `StoreHandle`.
#[derive(Debug, Clone)]
pub struct CloudSyncClient {
    http: reqwest::Client,
    base_url: String,
    token: Option<String>,
}

impl CloudSyncClient {
    pub fn new(base_url: impl Into<String>, token: Option<String>) -> Self {
        let mut builder = reqwest::Client::builder();
        if let Ok(ca_path) = std::env::var("SSL_CERT_FILE")
            && let Ok(pem) = std::fs::read(&ca_path)
            && let Ok(cert) = reqwest::Certificate::from_pem(&pem)
        {
            builder = builder.add_root_certificate(cert);
        }
        let http = builder.build().unwrap_or_else(|_| reqwest::Client::new());
        Self::with_http_client(http, base_url, token)
    }

    pub fn with_http_client(
        http: reqwest::Client,
        base_url: impl Into<String>,
        token: Option<String>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: token.filter(|t| !t.trim().is_empty()),
        }
    }

    /// Executes one full bidirectional sync round on a single channel:
    /// 1. Read local pending events and channel cursor.
    /// 2. POST to `/api/v1/sync`.
    /// 3. Apply acked/rejected/remote events and new cursor in one atomic SQLite tx.
    ///
    /// On any network or server failure, local SQLite is left untouched so pending
    /// events are never dropped.
    pub async fn sync_channel(
        &self,
        store: &StoreHandle,
        device_id: &str,
        channel: SyncChannel,
        batch_limit: usize,
    ) -> Result<SyncRoundReport, String> {
        let limit = batch_limit.clamp(1, 500);
        let pending = store
            .list_pending(channel, limit)
            .await
            .map_err(|e| format!("failed to list pending events: {e}"))?;
        let since_cloud_seq = store
            .get_cursor(channel)
            .await
            .map_err(|e| format!("failed to read sync cursor: {e}"))?;

        let envelopes: Vec<EventEnvelope> = pending.into_iter().map(|s| s.envelope).collect();
        let pushed_count = envelopes.len();

        let payload = SyncRequestWire {
            device_id,
            channel: channel_wire_name(channel),
            since_cloud_seq,
            limit,
            pending_events: &envelopes,
        };

        let url = format!("{}/api/v1/sync", self.base_url);
        let mut req = self.http.post(&url).json(&payload);
        if let Some(tok) = &self.token {
            req = req.bearer_auth(tok);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("cloud sync request failed: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("cloud sync rejected with HTTP {status}: {body}"));
        }

        let wire: SyncResponseWire = resp
            .json()
            .await
            .map_err(|e| format!("invalid cloud sync response JSON: {e}"))?;

        let acked_count = wire.acked.len();
        let rejected_count = wire.rejected_event_ids.len();
        let pulled_count = wire.remote_events.len();
        let next_cursor = wire.next_cursor;

        let batch = SyncBatch {
            channel,
            acked: wire
                .acked
                .into_iter()
                .map(|a| SyncedAck {
                    event_id: a.event_id,
                    cloud_seq: a.cloud_seq,
                })
                .collect(),
            rejected_event_ids: wire.rejected_event_ids,
            remote_events: wire
                .remote_events
                .into_iter()
                .map(|r| (r.cloud_seq, r.event))
                .collect(),
            new_cursor: (next_cursor > since_cloud_seq).then_some(next_cursor),
        };

        store
            .apply_sync_batch(batch)
            .await
            .map_err(|e| format!("failed to apply sync batch locally: {e}"))?;

        Ok(SyncRoundReport {
            channel,
            pushed_count,
            acked_count,
            rejected_count,
            pulled_count,
            next_cursor,
        })
    }

    /// Syncs `Priority` first (Memory + Experience Index + Conflicts), then `Stream`.
    pub async fn sync_all(
        &self,
        store: &StoreHandle,
        device_id: &str,
        batch_limit: usize,
    ) -> Result<(SyncRoundReport, SyncRoundReport), String> {
        let priority = self
            .sync_channel(store, device_id, SyncChannel::Priority, batch_limit)
            .await?;
        let stream = self
            .sync_channel(store, device_id, SyncChannel::Stream, batch_limit)
            .await?;
        Ok((priority, stream))
    }

    /// Attempts to acquire or renew a global exclusive task lease (e.g. Dreaming, Heartbeat).
    pub async fn acquire_lease(
        &self,
        lease_key: &str,
        device_id: &str,
        ttl_ms: u64,
    ) -> Result<LeaseStatus, String> {
        let url = format!("{}/api/v1/leases/acquire", self.base_url);
        let mut req = self.http.post(&url).json(&LeaseRequestWire {
            lease_key,
            device_id,
            ttl_ms,
        });
        if let Some(tok) = &self.token {
            req = req.bearer_auth(tok);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("cloud lease request failed: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("cloud lease rejected with HTTP {status}: {body}"));
        }

        resp.json::<LeaseStatus>()
            .await
            .map_err(|e| format!("invalid cloud lease response JSON: {e}"))
    }
}

fn channel_wire_name(channel: SyncChannel) -> &'static str {
    match channel {
        SyncChannel::Priority => "priority",
        SyncChannel::Stream => "stream",
    }
}
