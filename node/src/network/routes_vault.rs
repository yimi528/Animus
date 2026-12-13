use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::ApiState;

pub(super) fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/vault", get(list).post(upload))
        .route("/api/v1/vault/download", post(download))
        .route("/api/v1/vault/local", get(local_backups))
}

#[derive(Deserialize)]
struct Page {
    page: u32,
}

type ResultJson = Result<Json<Value>, (StatusCode, String)>;

fn unavailable() -> (StatusCode, String) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "Cloud sync not configured".into(),
    )
}

async fn local_backups(State(state): State<ApiState>) -> ResultJson {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&state.paths.backups_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "animus")
                && entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                files.push(path);
            }
        }
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    Ok(Json(json!(files)))
}

async fn list(State(state): State<ApiState>, Query(page): Query<Page>) -> ResultJson {
    let cloud = state.coordinator.cloud_client().ok_or_else(unavailable)?;
    let rows = cloud
        .vault_list(page.page)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!(rows)))
}

#[derive(Deserialize)]
struct Upload {
    path: String,
}

async fn upload(State(state): State<ApiState>, Json(body): Json<Upload>) -> ResultJson {
    let _lock = state
        .vault_lock
        .try_lock()
        .map_err(|_| (StatusCode::CONFLICT, "Transfer busy".into()))?;
    let cloud = state.coordinator.cloud_client().ok_or_else(unavailable)?;
    let canonical =
        std::fs::canonicalize(&body.path).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let is_local_animus_backup = state
        .paths
        .backups_dir
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir())
        && canonical.parent() == state.paths.backups_dir.canonicalize().ok().as_deref()
        && canonical.extension().is_some_and(|ext| ext == "animus")
        && canonical.is_file();
    if !is_local_animus_backup {
        return Err((
            StatusCode::FORBIDDEN,
            "Only encrypted .animus backup archives in backups/ can be uploaded to R2".into(),
        ));
    }
    let row = cloud
        .vault_upload_archive(canonical)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!(row)))
}

#[derive(Deserialize)]
struct Download {
    id: Uuid,
}

async fn download(State(state): State<ApiState>, Json(body): Json<Download>) -> ResultJson {
    let _lock = state
        .vault_lock
        .try_lock()
        .map_err(|_| (StatusCode::CONFLICT, "Transfer busy".into()))?;
    let cloud = state.coordinator.cloud_client().ok_or_else(unavailable)?;
    let path = cloud
        .vault_download(&state.paths, body.id)
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "path": path })))
}
