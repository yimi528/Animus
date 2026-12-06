use std::convert::Infallible;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::runtime::{BackupSyncStatus, FullBackupOutcome, MeteredDecision, StreamUploadOutcome};

use super::state::{ApiState, ServerPushEvent};

pub fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/events/stream", get(stream_server_events))
        .route("/api/v1/sync/status", get(get_sync_status))
        .route("/api/v1/sync/priority", post(trigger_priority_sync))
        .route("/api/v1/sync/experiences", post(upload_selected_experiences))
        .route("/api/v1/backup/full", post(trigger_full_backup))
        .route(
            "/api/v1/backup/metered-decision",
            post(respond_metered_decision),
        )
}

async fn stream_server_events(
    State(state): State<ApiState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.subscribe_events();
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
                    return Some((Ok(Event::default().data(data)), rx));
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[derive(Debug, Serialize)]
struct PrioritySyncResponse {
    cloud_configured: bool,
    acked_count: usize,
    rejected_count: usize,
    pulled_count: usize,
}

#[derive(Debug, Deserialize)]
struct UploadExperiencesRequest {
    experience_ids: Vec<Uuid>,
    #[serde(default)]
    force_on_metered: bool,
}

#[derive(Debug, Deserialize, Default)]
struct FullBackupRequest {
    #[serde(default)]
    local_only: bool,
    #[serde(default)]
    force_on_metered: bool,
}

#[derive(Debug, Deserialize)]
struct MeteredDecisionRequest {
    decision: MeteredDecision,
    #[serde(default)]
    remember: bool,
}

async fn get_sync_status(
    State(state): State<ApiState>,
) -> Result<Json<BackupSyncStatus>, (StatusCode, String)> {
    state
        .coordinator
        .status()
        .await
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn trigger_priority_sync(
    State(state): State<ApiState>,
) -> Result<Json<PrioritySyncResponse>, (StatusCode, String)> {
    match state.coordinator.sync_priority_once().await {
        Ok(Some((acked_count, rejected_count, pulled_count))) => {
            if rejected_count > 0 || pulled_count > 0 {
                let _ = state.run_post_sync_fix_and_refresh(pulled_count).await;
            }
            Ok(Json(PrioritySyncResponse {
                cloud_configured: true,
                acked_count,
                rejected_count,
                pulled_count,
            }))
        }
        Ok(None) => Ok(Json(PrioritySyncResponse {
            cloud_configured: false,
            acked_count: 0,
            rejected_count: 0,
            pulled_count: 0,
        })),
        Err(e) => Err((StatusCode::BAD_GATEWAY, e)),
    }
}

async fn upload_selected_experiences(
    State(state): State<ApiState>,
    Json(req): Json<UploadExperiencesRequest>,
) -> Result<Json<StreamUploadOutcome>, (StatusCode, String)> {
    let outcome = state
        .coordinator
        .upload_experiences(req.experience_ids, req.force_on_metered)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    if let StreamUploadOutcome::AwaitingMeteredConfirmation { prompt } = &outcome {
        state.publish_event(ServerPushEvent::MeteredPromptPending {
            prompt: prompt.clone(),
        });
    }
    Ok(Json(outcome))
}

async fn trigger_full_backup(
    State(state): State<ApiState>,
    payload: Option<Json<FullBackupRequest>>,
) -> Result<Json<FullBackupOutcome>, (StatusCode, String)> {
    let req = payload.map(|Json(v)| v).unwrap_or_default();
    let outcome = state
        .coordinator
        .run_full_backup(req.local_only, req.force_on_metered)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if let StreamUploadOutcome::AwaitingMeteredConfirmation { prompt } = &outcome.stream_upload {
        state.publish_event(ServerPushEvent::MeteredPromptPending {
            prompt: prompt.clone(),
        });
    }
    Ok(Json(outcome))
}

async fn respond_metered_decision(
    State(state): State<ApiState>,
    Json(req): Json<MeteredDecisionRequest>,
) -> Result<Json<StreamUploadOutcome>, (StatusCode, String)> {
    state
        .coordinator
        .respond_metered_prompt(req.decision, req.remember)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))
}
