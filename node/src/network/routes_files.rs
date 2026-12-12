use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{Engine, engine::general_purpose::STANDARD};
use iroh::EndpointAddr;
use serde::Deserialize;

use super::{ApiState, RpcRequest, RpcResponse};
use crate::storage::sqlite::PeerFile;

pub(super) fn router() -> Router<ApiState> {
    Router::new()
        .route("/api/v1/files", get(list))
        .route("/api/v1/files/{id}", get(download).delete(remove))
        .route("/api/v1/files/send", post(send))
}

// The name is display metadata only. Never interpret a peer's string as a path.
pub(super) fn decode_file(name: &str, data: &str) -> Option<Vec<u8>> {
    const MAX: usize = 1024 * 1024;
    if name.trim().is_empty() || name.len() > 255 || matches!(name, "." | "..")
        || name.contains(['/', '\\', ':']) || name.chars().any(char::is_control)
        || data.len() > MAX.div_ceil(3) * 4
    {
        return None;
    }
    STANDARD.decode(data).ok().filter(|bytes| bytes.len() <= MAX)
}

#[derive(Deserialize)]
struct Transfer {
    peer_id: String,
    name: String,
    data: String,
}

async fn send(
    State(state): State<ApiState>,
    Json(file): Json<Transfer>,
) -> Result<Json<bool>, (StatusCode, String)> {
    let p2p = state.p2p.ok_or((StatusCode::SERVICE_UNAVAILABLE, "P2P offline".into()))?;
    let peer = state.peers.resolve(&file.peer_id)
        .filter(|p| p.peer_id == file.peer_id)
        .ok_or((StatusCode::NOT_FOUND, "Unknown peer".into()))?;
    let id: iroh::EndpointId = peer.peer_id.parse()
        .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid endpoint ID".to_owned()))?;
    let target = peer.endpoint_addr.unwrap_or_else(|| EndpointAddr::from(id));
    if target.id != id || decode_file(&file.name, &file.data).is_none() {
        return Err((StatusCode::BAD_REQUEST, "Invalid destination or file".into()));
    }
    let request = RpcRequest::SendFile { name: file.name, data: file.data };
    match p2p.call_peer(target, request).await {
        Ok(RpcResponse::Ack { ok: true }) => Ok(Json(true)),
        Ok(RpcResponse::Error { code, .. }) => Err((StatusCode::BAD_GATEWAY, code)),
        _ => Err((StatusCode::BAD_GATEWAY, "Transfer not confirmed".into())),
    }
}

async fn list(State(state): State<ApiState>) -> Result<Json<Vec<PeerFile>>, StatusCode> {
    state.store.files().await.map(Json).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn download(State(state): State<ApiState>, Path(id): Path<i64>) -> Result<Json<String>, StatusCode> {
    let bytes = state.store.file_content(id).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    bytes.map(|b| Json(STANDARD.encode(b))).ok_or(StatusCode::NOT_FOUND)
}

async fn remove(State(state): State<ApiState>, Path(id): Path<i64>) -> Result<Json<bool>, StatusCode> {
    state.store.delete_file(id).await.map(Json).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

#[test]
fn rejects_paths_bad_encoding_and_oversized_input() {
    assert!(decode_file("../test", "YQ==").is_none());
    assert!(decode_file("a", "***").is_none());
    assert!(decode_file("a", &STANDARD.encode(vec![0; 1024 * 1024 + 1])).is_none());
    assert!(decode_file("a", &STANDARD.encode(vec![0; 1024 * 1024])).is_some());
}
