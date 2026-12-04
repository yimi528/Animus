use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::runtime::{BackupSyncStatus, FullBackupOutcome, MeteredDecision, StreamUploadOutcome};

use super::state::ApiState;

pub fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/sync/status", get(get_sync_status))
        .route("/api/v1/sync/priority", post(trigger_priority_sync))
        .route("/api/v1/sync/experiences", post(upload_selected_experiences))
        .route("/api/v1/backup/full", post(trigger_full_backup))
        .route(
            "/api/v1/backup/metered-decision",
            post(respond_metered_decision),
        )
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
        Ok(Some((acked_count, rejected_count, pulled_count))) => Ok(Json(PrioritySyncResponse {
            cloud_configured: true,
            acked_count,
            rejected_count,
            pulled_count,
        })),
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
    state
        .coordinator
        .upload_experiences(req.experience_ids, req.force_on_metered)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))
}

async fn trigger_full_backup(
    State(state): State<ApiState>,
    payload: Option<Json<FullBackupRequest>>,
) -> Result<Json<FullBackupOutcome>, (StatusCode, String)> {
    let req = payload.map(|Json(v)| v).unwrap_or_default();
    state
        .coordinator
        .run_full_backup(req.local_only, req.force_on_metered)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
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
