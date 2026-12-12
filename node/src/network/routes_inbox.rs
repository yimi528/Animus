use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use uuid::Uuid;

use super::ApiState;
use crate::storage::sqlite::InboxItem;

pub(super) fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/inbox", get(list))
        .route("/api/v1/inbox/{id}/read", put(mark_read))
}

async fn list(State(state): State<ApiState>) -> Result<Json<Vec<InboxItem>>, StatusCode> {
    state.store.inbox().await.map(Json).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn mark_read(State(state): State<ApiState>, Path(id): Path<Uuid>) -> Result<Json<bool>, StatusCode> {
    match state.store.mark_read(id).await {
        Ok(true) => Ok(Json(true)),
        Ok(false) => Err(StatusCode::NOT_FOUND),
        Err(_) => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}
